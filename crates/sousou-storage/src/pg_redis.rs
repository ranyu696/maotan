use async_trait::async_trait;
use chrono::{DateTime, Utc};
use redis::AsyncCommands;
use redis::aio::ConnectionManager;
use sousou_core::*;
use sqlx::postgres::PgPoolOptions;
use sqlx::{Connection, PgPool, Row};
use std::collections::HashMap;
use std::time::Duration;

const INIT_SQL: &str = include_str!("../../../migrations/0001_init.sql");
const ADMIN_CONSOLE_SQL: &str = include_str!("../../../migrations/0002_admin_console.sql");
const PEER_REVIEWS_SQL: &str = include_str!("../../../migrations/0003_peer_reviews.sql");
const PEER_TITLE_INDEX_SQL: &str = include_str!("../../../migrations/0004_peer_title_index.sql");
const DOC_SIMHASH_INDEX_SQL: &str = include_str!("../../../migrations/0005_doc_simhash_index.sql");
const PEER_QUALITY_SQL: &str = include_str!("../../../migrations/0006_peer_quality.sql");

/// Columns of `ad_campaigns` as `AdCampaign` expects them; `spent_today_cents` reads as 0
/// once the stored spend day is in the past (daily budgets roll over at UTC midnight).
/// A macro so queries can be assembled with `concat!` into `&'static str`.
macro_rules! ad_columns {
    () => {
        "id, owner_tg_uid, advertiser, placement, keywords, match_mode, title, target_url, \
         is_nsfw, bid_cpm_cents, daily_budget_cents, \
         CASE WHEN spent_day = CURRENT_DATE THEN spent_today_cents ELSE 0 END AS spent_today_cents, \
         impressions, clicks, audit_status, is_active, total_spent_cents, review_note"
    };
}

fn db_err(e: sqlx::Error) -> SousouError {
    SousouError::Storage(e.to_string())
}

/// Escapes LIKE/ILIKE wildcards in user-supplied search text.
fn escape_like(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

pub struct PostgresRedisStorage {
    pg: PgPool,
    redis: ConnectionManager,
}

impl PostgresRedisStorage {
    pub async fn connect(database_url: &str, redis_url: &str) -> Result<Self> {
        let pg = PgPoolOptions::new()
            .max_connections(16)
            .acquire_timeout(Duration::from_secs(4))
            .connect(database_url)
            .await
            .map_err(|e| SousouError::Storage(format!("postgres connect failed: {e}")))?;

        Self::run_migrations(&pg).await?;

        let client = redis::Client::open(redis_url)
            .map_err(|e| SousouError::Storage(format!("redis url invalid: {e}")))?;
        let redis = ConnectionManager::new(client)
            .await
            .map_err(|e| SousouError::Storage(format!("redis connect failed: {e}")))?;

        Ok(Self { pg, redis })
    }

    /// Applies each schema script once, in order, recorded in `schema_migrations`.
    ///
    /// Runs under a session advisory lock so instances booting together do not race
    /// inside Postgres' catalog, and skips already-applied versions so a normal boot
    /// takes no DDL locks on live tables. Scripts are idempotent, so databases created
    /// before version tracking existed simply re-apply 0001 once and record it.
    async fn run_migrations(pg: &PgPool) -> Result<()> {
        const MIGRATION_LOCK_KEY: i64 = 0x5050_7350_0001;
        const MIGRATIONS: &[(&str, &str)] = &[
            ("0001_init", INIT_SQL),
            ("0002_admin_console", ADMIN_CONSOLE_SQL),
            ("0003_peer_reviews", PEER_REVIEWS_SQL),
            ("0004_peer_title_index", PEER_TITLE_INDEX_SQL),
            ("0005_doc_simhash_index", DOC_SIMHASH_INDEX_SQL),
            ("0006_peer_quality", PEER_QUALITY_SQL),
        ];
        let mig_err = |stage: &str, e: sqlx::Error| SousouError::Storage(format!("migration {stage} failed: {e}"));

        let mut conn = pg.acquire().await.map_err(|e| mig_err("connect", e))?;
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(MIGRATION_LOCK_KEY)
            .execute(&mut *conn)
            .await
            .map_err(|e| mig_err("lock", e))?;

        let result = async {
            sqlx::raw_sql(
                "CREATE TABLE IF NOT EXISTS schema_migrations (version TEXT PRIMARY KEY, applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW())",
            )
            .execute(&mut *conn)
            .await
            .map_err(|e| mig_err("bookkeeping", e))?;
            let applied: Vec<String> = sqlx::query_scalar("SELECT version FROM schema_migrations")
                .fetch_all(&mut *conn)
                .await
                .map_err(|e| mig_err("bookkeeping", e))?;

            for (version, sql) in MIGRATIONS {
                if applied.iter().any(|v| v == version) {
                    continue;
                }
                let mut tx = conn.begin().await.map_err(|e| mig_err(version, e))?;
                sqlx::raw_sql(*sql).execute(&mut *tx).await.map_err(|e| mig_err(version, e))?;
                sqlx::query("INSERT INTO schema_migrations (version) VALUES ($1)")
                    .bind(*version)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| mig_err(version, e))?;
                tx.commit().await.map_err(|e| mig_err(version, e))?;
                tracing::info!("Applied schema migration {version}");
            }
            Ok::<(), SousouError>(())
        }
        .await;

        let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(MIGRATION_LOCK_KEY)
            .execute(&mut *conn)
            .await;
        result
    }

    fn row_to_peer(row: &sqlx::postgres::PgRow) -> TgPeer {
        TgPeer {
            id: row.get("id"),
            username: row.get("username"),
            invite_hash: row.get("invite_hash"),
            peer_type: row.get("peer_type"),
            title: row.get("title"),
            about: row.get("about"),
            member_count: row.get("member_count"),
            online_count: row.get("online_count"),
            avg_views: row.get("avg_views"),
            active_posters_ratio: row.get("active_posters_ratio"),
            tgcred_score: row.get("tgcred_score"),
            quality_score: row.try_get("quality_score").unwrap_or(0.5),
            impersonation_risk: row.get("impersonation_risk"),
            is_nsfw: row.get("is_nsfw"),
            simhash: row.get::<i64, _>("simhash") as u64,
            status: row.get("status"),
            resident_account_id: row.get("resident_account_id"),
            last_crawled_msg_id: row.get("last_crawled_msg_id"),
            last_message_at: row.get("last_message_at"),
            updated_at: row.get("updated_at"),
        }
    }

    fn row_to_ad(r: &sqlx::postgres::PgRow) -> AdCampaign {
        AdCampaign {
            id: r.get("id"),
            owner_tg_uid: r.get("owner_tg_uid"),
            advertiser: r.get("advertiser"),
            placement: r.get("placement"),
            keywords: r.get("keywords"),
            match_mode: r.get("match_mode"),
            title: r.get("title"),
            target_url: r.get("target_url"),
            is_nsfw: r.get("is_nsfw"),
            bid_cpm_cents: r.get("bid_cpm_cents"),
            daily_budget_cents: r.get("daily_budget_cents"),
            spent_today_cents: r.get("spent_today_cents"),
            impressions: r.get::<i64, _>("impressions") as u64,
            clicks: r.get::<i64, _>("clicks") as u64,
            audit_status: r.get("audit_status"),
            is_active: r.get("is_active"),
            total_spent_cents: r.get("total_spent_cents"),
            review_note: r.get("review_note"),
        }
    }

    fn row_to_wallet(r: &sqlx::postgres::PgRow) -> WalletAccount {
        WalletAccount {
            tg_user_id: r.get("tg_user_id"),
            ad_balance_cents: r.get("ad_balance_cents"),
            earning_balance_cents: r.get("earning_balance_cents"),
            total_recharged_cents: r.get("total_recharged_cents"),
            total_earned_cents: r.get("total_earned_cents"),
        }
    }

    fn row_to_withdrawal(r: &sqlx::postgres::PgRow) -> WithdrawalRequest {
        WithdrawalRequest {
            id: r.get("id"),
            tg_user_id: r.get("tg_user_id"),
            amount_cents: r.get("amount_cents"),
            chain: r.get("chain"),
            address: r.get("address"),
            status: r.get("status"),
            payout_tx_hash: r.get("payout_tx_hash"),
            reject_reason: r.get("reject_reason"),
            created_at: r.get("created_at"),
            processed_at: r.get("processed_at"),
        }
    }

    fn row_to_report(r: &sqlx::postgres::PgRow) -> ContentReport {
        ContentReport {
            id: r.get("id"),
            reporter_uid: r.get("reporter_uid"),
            target: r.get("target"),
            reason: r.get("reason"),
            status: r.get("status"),
            resolution: r.get("resolution"),
            created_at: r.get("created_at"),
            resolved_at: r.get("resolved_at"),
        }
    }

    /// Inserts a ledger row. Returns false when `tx_id` already exists (idempotent replay).
    async fn insert_ledger(
        conn: &mut sqlx::PgConnection,
        tx_id: &str,
        tg_user_id: i64,
        tx_kind: &str,
        balance: BalanceKind,
        amount_cents: i64,
        memo: &str,
    ) -> Result<bool> {
        let res = sqlx::query(
            "INSERT INTO wallet_transactions (tx_id, tg_user_id, tx_kind, amount_cents, balance_kind, memo) \
             VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (tx_id) DO NOTHING",
        )
        .bind(tx_id)
        .bind(tg_user_id)
        .bind(tx_kind)
        .bind(amount_cents)
        .bind(balance.as_str())
        .bind(memo)
        .execute(conn)
        .await
        .map_err(db_err)?;
        Ok(res.rows_affected() > 0)
    }

    /// Ensures a wallet row exists and locks it for the rest of the transaction.
    async fn lock_wallet(conn: &mut sqlx::PgConnection, tg_user_id: i64) -> Result<WalletAccount> {
        sqlx::query("INSERT INTO wallets (tg_user_id) VALUES ($1) ON CONFLICT (tg_user_id) DO NOTHING")
            .bind(tg_user_id)
            .execute(&mut *conn)
            .await
            .map_err(db_err)?;
        let row = sqlx::query("SELECT * FROM wallets WHERE tg_user_id = $1 FOR UPDATE")
            .bind(tg_user_id)
            .fetch_one(&mut *conn)
            .await
            .map_err(db_err)?;
        Ok(Self::row_to_wallet(&row))
    }

    fn row_to_doc(row: &sqlx::postgres::PgRow) -> IndexedDocument {
        let kind_str: String = row.get("doc_kind");
        let meta_val: serde_json::Value = row.get("media_meta");
        let media_meta: MediaMeta = serde_json::from_value(meta_val).unwrap_or_default();
        IndexedDocument {
            doc_id: row.get("doc_id"),
            doc_kind: DocKind::from_str_lossy(&kind_str).unwrap_or(DocKind::Post),
            peer_id: row.get::<Option<i64>, _>("peer_id").unwrap_or(0),
            peer_username: row.get("peer_username"),
            peer_title: row.get("peer_title"),
            message_id: row.get("message_id"),
            url: row.get("url"),
            title: row.get("title"),
            body: row.get("body"),
            media_codes: row.get("media_codes"),
            media_meta,
            media_fingerprint: row.get::<i64, _>("media_fingerprint") as u64,
            is_nsfw: row.get("is_nsfw"),
            has_vector: row.get("has_vector"),
            views: row.get("views"),
            forwards: row.get("forwards"),
            replies: row.get("replies"),
            impressions: row.get::<i64, _>("impressions") as u64,
            clicks: row.get::<i64, _>("clicks") as u64,
            simhash: row.get::<i64, _>("simhash") as u64,
            published_at: row.get("published_at"),
            indexed_at: row.get("indexed_at"),
        }
    }
}

#[async_trait]
impl StorageRepository for PostgresRedisStorage {
    async fn upsert_peer(&self, peer: &TgPeer) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO tg_peers (
                id, username, invite_hash, peer_type, title, about, member_count, online_count,
                avg_views, active_posters_ratio, tgcred_score, impersonation_risk, is_nsfw,
                simhash, status, resident_account_id, last_crawled_msg_id, last_message_at, updated_at
            ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,NOW())
            ON CONFLICT (id) DO UPDATE SET
                username = COALESCE(EXCLUDED.username, tg_peers.username),
                peer_type = EXCLUDED.peer_type,
                last_crawled_at = NOW(),
                invite_hash = COALESCE(EXCLUDED.invite_hash, tg_peers.invite_hash),
                title = EXCLUDED.title,
                about = EXCLUDED.about,
                member_count = EXCLUDED.member_count,
                online_count = EXCLUDED.online_count,
                avg_views = EXCLUDED.avg_views,
                active_posters_ratio = EXCLUDED.active_posters_ratio,
                is_nsfw = EXCLUDED.is_nsfw,
                simhash = EXCLUDED.simhash,
                resident_account_id = EXCLUDED.resident_account_id,
                last_crawled_msg_id = GREATEST(tg_peers.last_crawled_msg_id, EXCLUDED.last_crawled_msg_id),
                last_message_at = COALESCE(EXCLUDED.last_message_at, tg_peers.last_message_at),
                updated_at = NOW()
            "#,
        )
        .bind(peer.id)
        .bind(&peer.username)
        .bind(&peer.invite_hash)
        .bind(&peer.peer_type)
        .bind(&peer.title)
        .bind(&peer.about)
        .bind(peer.member_count)
        .bind(peer.online_count)
        .bind(peer.avg_views)
        .bind(peer.active_posters_ratio)
        .bind(peer.tgcred_score)
        .bind(peer.impersonation_risk)
        .bind(peer.is_nsfw)
        .bind(peer.simhash as i64)
        .bind(&peer.status)
        .bind(&peer.resident_account_id)
        .bind(peer.last_crawled_msg_id)
        .bind(peer.last_message_at)
        .execute(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(())
    }

    async fn get_peer(&self, peer_id: i64) -> Result<Option<TgPeer>> {
        let row = sqlx::query("SELECT * FROM tg_peers WHERE id = $1")
            .bind(peer_id)
            .fetch_optional(&self.pg)
            .await
            .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(row.as_ref().map(Self::row_to_peer))
    }

    async fn get_peers_batch(&self, peer_ids: &[i64]) -> Result<HashMap<i64, TgPeer>> {
        if peer_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = sqlx::query("SELECT * FROM tg_peers WHERE id = ANY($1)")
            .bind(peer_ids)
            .fetch_all(&self.pg)
            .await
            .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(rows
            .iter()
            .map(|r| {
                let p = Self::row_to_peer(r);
                (p.id, p)
            })
            .collect())
    }

    async fn list_all_peers(&self) -> Result<Vec<TgPeer>> {
        let rows = sqlx::query("SELECT * FROM tg_peers WHERE status IN ('active', 'pending')")
            .fetch_all(&self.pg)
            .await
            .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(rows.iter().map(Self::row_to_peer).collect())
    }

    async fn update_peer_scores(&self, updates: &[(i64, f64, bool)]) -> Result<()> {
        if updates.is_empty() {
            return Ok(());
        }
        // One statement for the whole graph; scores are derived data, so `updated_at`
        // (shown as the channel's last update) is left alone.
        let ids: Vec<i64> = updates.iter().map(|u| u.0).collect();
        let creds: Vec<f64> = updates.iter().map(|u| u.1).collect();
        let risks: Vec<bool> = updates.iter().map(|u| u.2).collect();
        sqlx::query(
            r#"
            UPDATE tg_peers p SET tgcred_score = u.cred, impersonation_risk = u.risk
            FROM UNNEST($1::bigint[], $2::float8[], $3::bool[]) AS u(id, cred, risk)
            WHERE p.id = u.id
            "#,
        )
        .bind(&ids)
        .bind(&creds)
        .bind(&risks)
        .execute(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn record_graph_edge(&self, edge: &GraphEdge) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO peer_graph_edges (src_peer_id, dst_peer_id, edge_kind, weight, updated_at)
            VALUES ($1, $2, $3, $4, NOW())
            ON CONFLICT (src_peer_id, dst_peer_id, edge_kind)
            DO UPDATE SET weight = LEAST(peer_graph_edges.weight + EXCLUDED.weight, 10.0), updated_at = NOW()
            "#,
        )
        .bind(edge.src_peer_id)
        .bind(edge.dst_peer_id)
        .bind(edge.edge_kind.as_str())
        .bind(edge.weight)
        .execute(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(())
    }

    async fn list_graph_edges(&self) -> Result<Vec<GraphEdge>> {
        let rows = sqlx::query("SELECT src_peer_id, dst_peer_id, edge_kind, weight FROM peer_graph_edges")
            .fetch_all(&self.pg)
            .await
            .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(rows
            .iter()
            .map(|r| {
                let k: String = r.get("edge_kind");
                let edge_kind = match k.as_str() {
                    "forward" => EdgeKind::Forward,
                    "recommendation" => EdgeKind::Recommendation,
                    "mention" => EdgeKind::Mention,
                    _ => EdgeKind::Link,
                };
                GraphEdge {
                    src_peer_id: r.get("src_peer_id"),
                    dst_peer_id: r.get("dst_peer_id"),
                    edge_kind,
                    weight: r.get("weight"),
                }
            })
            .collect())
    }

    async fn upsert_document(&self, doc: &IndexedDocument) -> Result<()> {
        let meta = serde_json::to_value(&doc.media_meta).unwrap_or_default();
        let peer_ref = if doc.peer_id == 0 { None } else { Some(doc.peer_id) };
        sqlx::query(
            r#"
            INSERT INTO indexed_documents (
                doc_id, doc_kind, peer_id, peer_username, peer_title, message_id, url, title, body,
                media_codes, media_meta, media_fingerprint, is_nsfw, has_vector, views, forwards,
                replies, impressions, clicks, simhash, published_at, indexed_at
            ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,NOW())
            ON CONFLICT (doc_id) DO UPDATE SET
                title = EXCLUDED.title,
                body = EXCLUDED.body,
                media_codes = EXCLUDED.media_codes,
                media_meta = EXCLUDED.media_meta,
                media_fingerprint = EXCLUDED.media_fingerprint,
                is_nsfw = EXCLUDED.is_nsfw,
                has_vector = EXCLUDED.has_vector,
                views = GREATEST(indexed_documents.views, EXCLUDED.views),
                forwards = GREATEST(indexed_documents.forwards, EXCLUDED.forwards),
                simhash = EXCLUDED.simhash,
                indexed_at = NOW()
            "#,
        )
        .bind(&doc.doc_id)
        .bind(doc.doc_kind.as_str())
        .bind(peer_ref)
        .bind(&doc.peer_username)
        .bind(&doc.peer_title)
        .bind(doc.message_id)
        .bind(&doc.url)
        .bind(&doc.title)
        .bind(&doc.body)
        .bind(&doc.media_codes)
        .bind(meta)
        .bind(doc.media_fingerprint as i64)
        .bind(doc.is_nsfw)
        .bind(doc.has_vector)
        .bind(doc.views)
        .bind(doc.forwards)
        .bind(doc.replies)
        .bind(doc.impressions as i64)
        .bind(doc.clicks as i64)
        .bind(doc.simhash as i64)
        .bind(doc.published_at)
        .execute(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(())
    }

    async fn get_document(&self, doc_id: &str) -> Result<Option<IndexedDocument>> {
        let row = sqlx::query("SELECT * FROM indexed_documents WHERE doc_id = $1")
            .bind(doc_id)
            .fetch_optional(&self.pg)
            .await
            .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(row.as_ref().map(Self::row_to_doc))
    }

    async fn list_peer_top_documents(&self, peer_id: i64, limit: usize) -> Result<Vec<IndexedDocument>> {
        let rows = sqlx::query(
            "SELECT * FROM indexed_documents WHERE peer_id = $1 AND doc_kind NOT IN ('channel','group') ORDER BY views DESC, published_at DESC LIMIT $2",
        )
        .bind(peer_id)
        .bind(limit as i64)
        .fetch_all(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(rows.iter().map(Self::row_to_doc).collect())
    }

    async fn record_click(&self, doc_id: &str, tg_user_id: Option<i64>, kind: DocKind) -> Result<()> {
        // A click is also a taste signal: was the clicked result (or its channel) adult?
        let row = sqlx::query(
            "UPDATE indexed_documents d SET clicks = d.clicks + 1 WHERE d.doc_id = $1 \
             RETURNING d.is_nsfw OR COALESCE((SELECT p.is_nsfw FROM tg_peers p WHERE p.id = d.peer_id), FALSE) AS adult",
        )
        .bind(doc_id)
        .fetch_optional(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;

        if let Some(uid) = tg_user_id {
            let mut conn = self.redis.clone();
            let key = format!("sousou:user_pref:{uid}");
            let _: std::result::Result<i64, _> = conn.hincr(&key, kind.as_str(), 1).await;
            if let Some(adult) = row.and_then(|r| r.try_get::<bool, _>("adult").ok()) {
                let _ = self.record_adult_signal(uid, adult, if adult { 2 } else { 1 }).await;
            }
        }
        Ok(())
    }

    async fn record_adult_signal(&self, tg_user_id: i64, adult: bool, weight: u32) -> Result<()> {
        let mut conn = self.redis.clone();
        let key = format!("sousou:user_adult:{tg_user_id}");
        let _: std::result::Result<i64, _> = conn.hincr(&key, if adult { "a" } else { "c" }, weight as i64).await;
        let counts: HashMap<String, u64> = conn.hgetall(&key).await.unwrap_or_default();
        let (a, c) = (counts.get("a").copied().unwrap_or(0), counts.get("c").copied().unwrap_or(0));
        if a + c > 200 {
            let _: std::result::Result<(), _> = conn.hset_multiple(&key, &[("a", a / 2), ("c", c / 2)]).await;
        }
        Ok(())
    }

    async fn get_adult_affinity(&self, tg_user_id: i64) -> Result<f64> {
        let mut conn = self.redis.clone();
        let counts: HashMap<String, u64> = conn.hgetall(format!("sousou:user_adult:{tg_user_id}")).await.unwrap_or_default();
        let (a, c) = (counts.get("a").copied().unwrap_or(0) as f64, counts.get("c").copied().unwrap_or(0) as f64);
        Ok((a + 1.0) / (a + c + 2.0))
    }

    async fn record_impressions(&self, doc_ids: &[String]) -> Result<()> {
        if doc_ids.is_empty() {
            return Ok(());
        }
        sqlx::query("UPDATE indexed_documents SET impressions = impressions + 1 WHERE doc_id = ANY($1)")
            .bind(doc_ids)
            .execute(&self.pg)
            .await
            .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(())
    }

    async fn get_user_category_affinity(&self, tg_user_id: i64) -> Result<HashMap<DocKind, f64>> {
        let mut conn = self.redis.clone();
        let key = format!("sousou:user_pref:{tg_user_id}");
        let raw: HashMap<String, u64> = conn.hgetall(&key).await.unwrap_or_default();
        let total: u64 = raw.values().sum();
        if total == 0 {
            return Ok(HashMap::new());
        }
        let mut out = HashMap::new();
        for (k, v) in raw {
            if let Some(kind) = DocKind::from_str_lossy(&k) {
                out.insert(kind, v as f64 / total as f64);
            }
        }
        Ok(out)
    }

    async fn enqueue_crawl_task(&self, task: CrawlTask) -> Result<bool> {
        let res = sqlx::query(
            r#"
            INSERT INTO crawl_submissions (raw_target, source, submitted_by_tg_uid, priority, state)
            VALUES ($1, $2, $3, $4, 'queued')
            ON CONFLICT (raw_target) DO NOTHING
            "#,
        )
        .bind(&task.target)
        .bind(&task.source)
        .bind(task.submitted_by)
        .bind(task.priority)
        .execute(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;

        if res.rows_affected() > 0 {
            let mut conn = self.redis.clone();
            let payload = serde_json::to_string(&task).unwrap_or_default();
            let _: std::result::Result<i64, _> =
                conn.zadd("sousou:crawl_zset", payload, task.priority).await;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    async fn pop_crawl_task(&self) -> Result<Option<CrawlTask>> {
        let mut conn = self.redis.clone();
        let popped: Vec<(String, f64)> = conn
            .zpopmax("sousou:crawl_zset", 1)
            .await
            .unwrap_or_default();
        if let Some((payload, _)) = popped.into_iter().next() {
            if let Ok(task) = serde_json::from_str::<CrawlTask>(&payload) {
                let _ = sqlx::query(
                    "UPDATE crawl_submissions SET state = 'processing', processed_at = NOW() WHERE raw_target = $1",
                )
                .bind(&task.target)
                .execute(&self.pg)
                .await;
                return Ok(Some(task));
            }
        }
        Ok(None)
    }

    async fn finish_crawl_task(&self, task: &CrawlTask, state: &str, reason: Option<&str>) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO crawl_submissions (raw_target, source, submitted_by_tg_uid, priority, state, reject_reason, processed_at)
            VALUES ($1, $2, $3, $4, $5, $6, NOW())
            ON CONFLICT (raw_target) DO UPDATE SET
                state = EXCLUDED.state, reject_reason = EXCLUDED.reject_reason, processed_at = NOW()
            "#,
        )
        .bind(&task.target)
        .bind(&task.source)
        .bind(task.submitted_by)
        .bind(task.priority)
        .bind(state)
        .bind(reason.map(|r| r.chars().take(500).collect::<String>()))
        .execute(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn requeue_stale_crawls(&self, older_than_hours: i64, limit: usize) -> Result<usize> {
        // `processing` rows older than an hour belong to a worker that died mid-crawl.
        let rows = sqlx::query(
            r#"
            UPDATE crawl_submissions SET state = 'queued', reject_reason = NULL
            WHERE id IN (
                SELECT id FROM crawl_submissions
                WHERE raw_target LIKE '@%'
                  AND (
                    (state IN ('indexed', 'failed') AND processed_at < NOW() - make_interval(hours => $1::int))
                    OR (state = 'processing' AND processed_at < NOW() - INTERVAL '1 hour')
                  )
                ORDER BY priority DESC, processed_at ASC
                LIMIT $2
            )
            RETURNING raw_target, source, priority, submitted_by_tg_uid
            "#,
        )
        .bind(older_than_hours.clamp(0, 24 * 365) as i32)
        .bind(limit as i64)
        .fetch_all(&self.pg)
        .await
        .map_err(db_err)?;
        let mut conn = self.redis.clone();
        for r in &rows {
            let task = CrawlTask {
                target: r.get("raw_target"),
                source: r.get("source"),
                priority: r.get("priority"),
                submitted_by: r.get("submitted_by_tg_uid"),
            };
            let payload = serde_json::to_string(&task).unwrap_or_default();
            let _: std::result::Result<i64, _> = conn.zadd("sousou:crawl_zset", payload, task.priority).await;
        }
        Ok(rows.len())
    }

    async fn list_submissions(&self, limit: usize) -> Result<Vec<(i64, CrawlTask, String)>> {
        let rows = sqlx::query(
            "SELECT id, raw_target, source, submitted_by_tg_uid, priority, state FROM crawl_submissions ORDER BY id DESC LIMIT $1",
        )
        .bind(limit as i64)
        .fetch_all(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(rows
            .iter()
            .map(|r| {
                (
                    r.get("id"),
                    CrawlTask {
                        target: r.get("raw_target"),
                        source: r.get("source"),
                        priority: r.get("priority"),
                        submitted_by: r.get("submitted_by_tg_uid"),
                    },
                    r.get("state"),
                )
            })
            .collect())
    }

    async fn list_crawler_accounts(&self) -> Result<Vec<CrawlerAccount>> {
        let rows = sqlx::query("SELECT * FROM crawler_accounts ORDER BY health_score DESC")
            .fetch_all(&self.pg)
            .await
            .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(rows
            .iter()
            .map(|r| CrawlerAccount {
                id: r.get("id"),
                phone_masked: r.get("phone_masked"),
                session_path: r.get("session_path"),
                proxy_url: r.get("proxy_url"),
                status: r.get("status"),
                flood_wait_until: r.get("flood_wait_until"),
                joined_groups_count: r.get("joined_groups_count"),
                daily_joins: r.get("daily_joins"),
                total_crawled: r.get::<i64, _>("total_crawled") as u64,
                health_score: r.get("health_score"),
            })
            .collect())
    }

    async fn upsert_crawler_account(&self, a: &CrawlerAccount) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO crawler_accounts (id, phone_masked, session_path, proxy_url, status, flood_wait_until, joined_groups_count, daily_joins, total_crawled, health_score, last_used_at)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,NOW())
            ON CONFLICT (id) DO UPDATE SET
                status = EXCLUDED.status,
                flood_wait_until = EXCLUDED.flood_wait_until,
                joined_groups_count = EXCLUDED.joined_groups_count,
                daily_joins = EXCLUDED.daily_joins,
                total_crawled = EXCLUDED.total_crawled,
                health_score = EXCLUDED.health_score,
                last_used_at = NOW()
            "#,
        )
        .bind(&a.id)
        .bind(&a.phone_masked)
        .bind(&a.session_path)
        .bind(&a.proxy_url)
        .bind(&a.status)
        .bind(a.flood_wait_until)
        .bind(a.joined_groups_count)
        .bind(a.daily_joins)
        .bind(a.total_crawled as i64)
        .bind(a.health_score)
        .execute(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(())
    }

    async fn find_stale_resident_peers(&self, inactive_days: i64) -> Result<Vec<TgPeer>> {
        let rows = sqlx::query(
            "SELECT * FROM tg_peers WHERE resident_account_id IS NOT NULL AND (last_message_at IS NULL OR last_message_at < NOW() - ($1 || ' days')::interval)",
        )
        .bind(inactive_days)
        .fetch_all(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(rows.iter().map(Self::row_to_peer).collect())
    }

    async fn is_peer_blacklisted(&self, peer_id: i64, username: Option<&str>) -> Result<bool> {
        let pid_str = peer_id.to_string();
        let uname = username.unwrap_or_default().to_ascii_lowercase();
        let row = sqlx::query(
            "SELECT 1 FROM blacklist_rules WHERE (rule_type = 'peer_id' AND pattern = $1) OR (rule_type = 'username' AND LOWER(pattern) = $2) LIMIT 1",
        )
        .bind(pid_str)
        .bind(uname)
        .fetch_optional(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(row.is_some())
    }

    async fn blacklisted_peers(&self, peers: &[(i64, Option<String>)]) -> Result<std::collections::HashSet<i64>> {
        if peers.is_empty() {
            return Ok(Default::default());
        }
        let ids: Vec<String> = peers.iter().map(|(id, _)| id.to_string()).collect();
        let names: Vec<String> = peers.iter().filter_map(|(_, u)| u.as_ref().map(|u| u.to_ascii_lowercase())).collect();
        let rows = sqlx::query(
            "SELECT rule_type, LOWER(pattern) AS pattern FROM blacklist_rules \
             WHERE (rule_type = 'peer_id' AND pattern = ANY($1)) OR (rule_type = 'username' AND LOWER(pattern) = ANY($2))",
        )
        .bind(&ids)
        .bind(&names)
        .fetch_all(&self.pg)
        .await
        .map_err(db_err)?;
        let mut hit_ids = std::collections::HashSet::new();
        let mut hit_names = std::collections::HashSet::new();
        for r in &rows {
            let pattern: String = r.try_get("pattern").unwrap_or_default();
            match r.try_get::<String, _>("rule_type").unwrap_or_default().as_str() {
                "peer_id" => {
                    hit_ids.insert(pattern);
                }
                _ => {
                    hit_names.insert(pattern);
                }
            }
        }
        Ok(peers
            .iter()
            .filter(|(id, u)| {
                hit_ids.contains(&id.to_string()) || u.as_ref().is_some_and(|u| hit_names.contains(&u.to_ascii_lowercase()))
            })
            .map(|(id, _)| *id)
            .collect())
    }

    async fn add_blacklist_rule(&self, rule_type: &str, pattern: &str, reason: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO blacklist_rules (rule_type, pattern, reason) VALUES ($1, $2, $3) ON CONFLICT (pattern) DO NOTHING",
        )
        .bind(rule_type)
        .bind(pattern)
        .bind(reason)
        .execute(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;
        if rule_type == "peer_id" {
            if let Ok(pid) = pattern.parse::<i64>() {
                self.set_peer_status(pid, "blacklisted").await?;
            }
        } else if rule_type == "username" {
            sqlx::query("UPDATE tg_peers SET status = 'blacklisted', updated_at = NOW() WHERE LOWER(username) = LOWER($1)")
                .bind(pattern.trim_start_matches('@'))
                .execute(&self.pg)
                .await
                .map_err(db_err)?;
        }
        Ok(())
    }

    async fn list_blacklist_rules(&self) -> Result<Vec<(i64, String, String, String)>> {
        let rows = sqlx::query("SELECT id, rule_type, pattern, reason FROM blacklist_rules ORDER BY id DESC")
            .fetch_all(&self.pg)
            .await
            .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(rows
            .iter()
            .map(|r| (r.get("id"), r.get("rule_type"), r.get("pattern"), r.get("reason")))
            .collect())
    }

    async fn upsert_group_settings(&self, s: &GroupSettings) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO group_settings (chat_id, chat_title, chat_username, owner_tg_uid, trigger_mode, auto_delete_secs, allow_public_index, safe_mode, updated_at)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,NOW())
            ON CONFLICT (chat_id) DO UPDATE SET
                chat_title = EXCLUDED.chat_title,
                chat_username = EXCLUDED.chat_username,
                trigger_mode = EXCLUDED.trigger_mode,
                auto_delete_secs = EXCLUDED.auto_delete_secs,
                allow_public_index = EXCLUDED.allow_public_index,
                safe_mode = EXCLUDED.safe_mode,
                updated_at = NOW()
            "#,
        )
        .bind(s.chat_id)
        .bind(&s.chat_title)
        .bind(&s.chat_username)
        .bind(s.owner_tg_uid)
        .bind(&s.trigger_mode)
        .bind(s.auto_delete_secs as i32)
        .bind(s.allow_public_index)
        .bind(s.safe_mode)
        .execute(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(())
    }

    async fn get_group_settings(&self, chat_id: i64) -> Result<Option<GroupSettings>> {
        let row = sqlx::query("SELECT * FROM group_settings WHERE chat_id = $1")
            .bind(chat_id)
            .fetch_optional(&self.pg)
            .await
            .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(row.map(|r| GroupSettings {
            chat_id: r.get("chat_id"),
            chat_title: r.get("chat_title"),
            chat_username: r.get("chat_username"),
            owner_tg_uid: r.get("owner_tg_uid"),
            trigger_mode: r.get("trigger_mode"),
            auto_delete_secs: r.get::<i32, _>("auto_delete_secs") as u32,
            allow_public_index: r.get("allow_public_index"),
            safe_mode: r.get("safe_mode"),
        }))
    }

    async fn record_group_search_uv(
        &self,
        group_id: i64,
        searcher_uid: i64,
        reward_cents: i64,
    ) -> Result<bool> {
        let Some(settings) = self.get_group_settings(group_id).await? else {
            return Ok(false);
        };
        if settings.owner_tg_uid == searcher_uid {
            return Ok(false);
        }
        let mut conn = self.redis.clone();
        let day = Utc::now().format("%Y-%m-%d").to_string();
        let uv_key = format!("sousou:uv:{group_id}:{day}");
        let added: bool = redis::cmd("PFADD")
            .arg(&uv_key)
            .arg(searcher_uid)
            .query_async(&mut conn)
            .await
            .unwrap_or(false);
        if !added {
            return Ok(false);
        }
        let mut tx = self.pg.begin().await.map_err(db_err)?;
        sqlx::query(
            r#"
            INSERT INTO wallets (tg_user_id, earning_balance_cents, total_earned_cents)
            VALUES ($1, $2, $2)
            ON CONFLICT (tg_user_id) DO UPDATE SET
                earning_balance_cents = wallets.earning_balance_cents + $2,
                total_earned_cents = wallets.total_earned_cents + $2,
                updated_at = NOW()
            "#,
        )
        .bind(settings.owner_tg_uid)
        .bind(reward_cents)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        // One aggregated ledger row per group per day keeps the ledger reconcilable
        // without writing a row for every single searcher.
        sqlx::query(
            r#"
            INSERT INTO wallet_transactions (tx_id, tg_user_id, tx_kind, amount_cents, balance_kind, memo)
            VALUES ($1, $2, 'group_uv_reward', $3, 'earning', $4)
            ON CONFLICT (tx_id) DO UPDATE SET amount_cents = wallet_transactions.amount_cents + EXCLUDED.amount_cents
            "#,
        )
        .bind(format!("uv:{group_id}:{day}"))
        .bind(settings.owner_tg_uid)
        .bind(reward_cents)
        .bind(format!("group {group_id} UV rewards {day}"))
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        Ok(true)
    }

    async fn list_active_ads(&self, include_nsfw: bool) -> Result<Vec<AdCampaign>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            ad_columns!(),
            " FROM ad_campaigns a \
             LEFT JOIN wallets w ON w.tg_user_id = a.owner_tg_uid \
             WHERE a.is_active = TRUE AND a.audit_status = 'approved' \
               AND (a.spent_day <> CURRENT_DATE OR a.spent_today_cents < a.daily_budget_cents) \
               AND ($1 OR a.is_nsfw = FALSE) \
               AND (a.owner_tg_uid = 0 OR COALESCE(w.ad_balance_cents, 0) > 0)"
        ))
            .bind(include_nsfw)
            .fetch_all(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(rows.iter().map(Self::row_to_ad).collect())
    }

    async fn create_ad_campaign(&self, ad: AdCampaign) -> Result<i64> {
        let row = sqlx::query(
            r#"
            INSERT INTO ad_campaigns (owner_tg_uid, advertiser, placement, keywords, match_mode, title, target_url, is_nsfw, bid_cpm_cents, daily_budget_cents, audit_status, is_active, review_note)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)
            RETURNING id
            "#,
        )
        .bind(ad.owner_tg_uid)
        .bind(&ad.advertiser)
        .bind(&ad.placement)
        .bind(&ad.keywords)
        .bind(&ad.match_mode)
        .bind(&ad.title)
        .bind(&ad.target_url)
        .bind(ad.is_nsfw)
        .bind(ad.bid_cpm_cents)
        .bind(ad.daily_budget_cents)
        .bind(&ad.audit_status)
        .bind(ad.is_active)
        .bind(&ad.review_note)
        .fetch_one(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(row.get("id"))
    }

    async fn charge_ad_impression(&self, campaign_id: i64) -> Result<()> {
        let mut tx = self.pg.begin().await.map_err(db_err)?;
        let Some(row) = sqlx::query(
            "SELECT owner_tg_uid, bid_cpm_cents, spend_remainder_millicents FROM ad_campaigns WHERE id = $1 FOR UPDATE",
        )
        .bind(campaign_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?
        else {
            return Ok(());
        };
        let owner: i64 = row.get("owner_tg_uid");
        let bid_cpm: i32 = row.get("bid_cpm_cents");
        let remainder: i32 = row.get("spend_remainder_millicents");

        // CPM is cents per 1000 impressions, i.e. `bid_cpm` millicents per impression.
        let acc = remainder as i64 + bid_cpm.max(0) as i64;
        let due_cents = acc / 1000;
        let new_remainder = (acc % 1000) as i32;

        let charged = if owner != 0 && due_cents > 0 {
            let wallet = Self::lock_wallet(&mut tx, owner).await?;
            let charged = due_cents.min(wallet.ad_balance_cents.max(0));
            if charged > 0 {
                sqlx::query("UPDATE wallets SET ad_balance_cents = ad_balance_cents - $2, updated_at = NOW() WHERE tg_user_id = $1")
                    .bind(owner)
                    .bind(charged)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                sqlx::query(
                    r#"
                    INSERT INTO wallet_transactions (tx_id, tg_user_id, tx_kind, amount_cents, balance_kind, memo)
                    VALUES ('adspend:' || $1::text || ':' || CURRENT_DATE::text, $2, 'ad_spend', $3, 'ad', 'campaign #' || $1::text || ' daily spend')
                    ON CONFLICT (tx_id) DO UPDATE SET amount_cents = wallet_transactions.amount_cents + EXCLUDED.amount_cents
                    "#,
                )
                .bind(campaign_id)
                .bind(owner)
                .bind(-charged)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            }
            charged
        } else {
            // House sponsorships are prepaid offline: track spend, bill nobody.
            due_cents
        };

        sqlx::query(
            r#"
            UPDATE ad_campaigns SET
                impressions = impressions + 1,
                spent_today_cents = CASE WHEN spent_day = CURRENT_DATE THEN spent_today_cents + $2 ELSE $2 END,
                spent_day = CURRENT_DATE,
                spend_remainder_millicents = $3,
                total_spent_cents = total_spent_cents + $2
            WHERE id = $1
            "#,
        )
        .bind(campaign_id)
        .bind(charged as i32)
        .bind(new_remainder)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    async fn record_ad_click(&self, campaign_id: i64) -> Result<Option<String>> {
        let row = sqlx::query(
            "UPDATE ad_campaigns SET clicks = clicks + 1 WHERE id = $1 RETURNING target_url",
        )
        .bind(campaign_id)
        .fetch_optional(&self.pg)
        .await
        .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(row.map(|r| r.get("target_url")))
    }

    async fn get_wallet(&self, tg_user_id: i64) -> Result<WalletAccount> {
        let row = sqlx::query("SELECT * FROM wallets WHERE tg_user_id = $1")
            .bind(tg_user_id)
            .fetch_optional(&self.pg)
            .await
            .map_err(|e| SousouError::Storage(e.to_string()))?;
        Ok(row
            .map(|r| WalletAccount {
                tg_user_id: r.get("tg_user_id"),
                ad_balance_cents: r.get("ad_balance_cents"),
                earning_balance_cents: r.get("earning_balance_cents"),
                total_recharged_cents: r.get("total_recharged_cents"),
                total_earned_cents: r.get("total_earned_cents"),
            })
            .unwrap_or(WalletAccount {
                tg_user_id,
                ..Default::default()
            }))
    }

    async fn credit_ad_wallet(
        &self,
        tg_user_id: i64,
        cents: i64,
        tx_id: &str,
        memo: &str,
    ) -> Result<WalletAccount> {
        if cents <= 0 {
            return Err(SousouError::Internal("deposit amount must be positive".into()));
        }
        let mut tx = self.pg.begin().await.map_err(db_err)?;
        let fresh = Self::insert_ledger(&mut tx, tx_id, tg_user_id, "usdt_deposit", BalanceKind::Ad, cents, memo).await?;
        if fresh {
            sqlx::query(
                r#"
                INSERT INTO wallets (tg_user_id, ad_balance_cents, total_recharged_cents)
                VALUES ($1, $2, $2)
                ON CONFLICT (tg_user_id) DO UPDATE SET
                    ad_balance_cents = wallets.ad_balance_cents + $2,
                    total_recharged_cents = wallets.total_recharged_cents + $2,
                    updated_at = NOW()
                "#,
            )
            .bind(tg_user_id)
            .bind(cents)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
        tx.commit().await.map_err(db_err)?;
        self.get_wallet(tg_user_id).await
    }

    async fn swap_earning_to_ad_balance(&self, tg_user_id: i64, cents: i64) -> Result<WalletAccount> {
        if cents <= 0 {
            return Err(SousouError::Internal("swap amount must be positive".into()));
        }
        let mut tx = self.pg.begin().await.map_err(db_err)?;
        let current = Self::lock_wallet(&mut tx, tg_user_id).await?;
        if current.earning_balance_cents < cents {
            return Err(SousouError::InsufficientBalance {
                required: cents,
                available: current.earning_balance_cents,
            });
        }
        sqlx::query(
            "UPDATE wallets SET earning_balance_cents = earning_balance_cents - $2, ad_balance_cents = ad_balance_cents + $2, updated_at = NOW() WHERE tg_user_id = $1",
        )
        .bind(tg_user_id)
        .bind(cents)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        let swap_id = uuid::Uuid::new_v4();
        Self::insert_ledger(&mut tx, &format!("swap:{swap_id}:out"), tg_user_id, "earning_to_ad_swap", BalanceKind::Earning, -cents, "1:1 swap to ad balance").await?;
        Self::insert_ledger(&mut tx, &format!("swap:{swap_id}:in"), tg_user_id, "earning_to_ad_swap", BalanceKind::Ad, cents, "1:1 swap from earnings").await?;
        tx.commit().await.map_err(db_err)?;
        self.get_wallet(tg_user_id).await
    }

    async fn record_search_log(
        &self,
        tg_user_id: Option<i64>,
        source_group_id: Option<i64>,
        bot_username: &str,
        query: &str,
        category: &str,
        result_count: usize,
        latency_ms: u64,
        chat_type: &str,
    ) -> Result<()> {
        let _ = sqlx::query(
            "INSERT INTO search_logs (tg_user_id, source_group_id, bot_username, query_raw, category, result_count, latency_ms, source_chat_type) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(tg_user_id)
        .bind(source_group_id)
        .bind(bot_username)
        .bind(query)
        .bind(category)
        .bind(result_count as i32)
        .bind(latency_ms as i32)
        .bind(chat_type)
        .execute(&self.pg)
        .await;
        Ok(())
    }

    async fn put_query_token(&self, token: &str, query: &str) -> Result<()> {
        let mut conn = self.redis.clone();
        let _: () = conn
            .set_ex(format!("sousou:qtok:{token}"), query, 30 * 24 * 3600)
            .await
            .map_err(|e| SousouError::Storage(format!("redis set query token failed: {e}")))?;
        Ok(())
    }

    async fn get_query_token(&self, token: &str) -> Result<Option<String>> {
        let mut conn = self.redis.clone();
        conn.get(format!("sousou:qtok:{token}"))
            .await
            .map_err(|e| SousouError::Storage(format!("redis get query token failed: {e}")))
    }

    async fn get_user_recent_queries(&self, tg_user_id: i64, limit: usize) -> Result<Vec<String>> {
        let rows = sqlx::query(
            "SELECT query_raw FROM search_logs WHERE tg_user_id = $1 ORDER BY id DESC LIMIT $2",
        )
        .bind(tg_user_id)
        .bind((limit * 2) as i64)
        .fetch_all(&self.pg)
        .await
        .unwrap_or_default();

        let mut out = Vec::new();
        for r in rows {
            let q: String = r.get("query_raw");
            if !out.contains(&q) {
                out.push(q);
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    async fn get_metrics(&self) -> Result<SystemMetrics> {
        let peers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tg_peers")
            .fetch_one(&self.pg)
            .await
            .unwrap_or(0);
        let docs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM indexed_documents")
            .fetch_one(&self.pg)
            .await
            .unwrap_or(0);
        let videos: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM indexed_documents WHERE doc_kind = 'video'")
                .fetch_one(&self.pg)
                .await
                .unwrap_or(0);
        let queued: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM crawl_submissions WHERE state = 'queued'")
                .fetch_one(&self.pg)
                .await
                .unwrap_or(0);
        let accounts: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM crawler_accounts WHERE status = 'healthy'")
                .fetch_one(&self.pg)
                .await
                .unwrap_or(0);
        let ads: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM ad_campaigns WHERE is_active = TRUE")
                .fetch_one(&self.pg)
                .await
                .unwrap_or(0);
        let queries: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM search_logs WHERE created_at > NOW() - INTERVAL '24 hours'",
        )
        .fetch_one(&self.pg)
        .await
        .unwrap_or(0);

        Ok(SystemMetrics {
            total_peers: peers as usize,
            total_documents: docs as usize,
            total_videos: videos as usize,
            queued_crawl_tasks: queued as usize,
            healthy_crawler_accounts: accounts as usize,
            active_ad_campaigns: ads as usize,
            queries_today: queries as u64,
        })
    }

    // ------------------------------------------------------------------
    // Admin console: ad review
    // ------------------------------------------------------------------

    async fn list_ads_admin(&self, audit_status: Option<&str>, limit: usize) -> Result<Vec<AdCampaign>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            ad_columns!(),
            " FROM ad_campaigns WHERE ($1::text IS NULL OR audit_status = $1) ORDER BY created_at DESC LIMIT $2"
        ))
            .bind(audit_status)
            .bind(limit as i64)
            .fetch_all(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(rows.iter().map(Self::row_to_ad).collect())
    }

    async fn get_ad_campaign(&self, id: i64) -> Result<Option<AdCampaign>> {
        let row = sqlx::query(concat!("SELECT ", ad_columns!(), " FROM ad_campaigns WHERE id = $1"))
            .bind(id)
            .fetch_optional(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(row.as_ref().map(Self::row_to_ad))
    }

    async fn review_ad_campaign(&self, id: i64, approve: bool, note: &str) -> Result<Option<AdCampaign>> {
        let res = sqlx::query(
            "UPDATE ad_campaigns SET audit_status = $2, review_note = $3, reviewed_at = NOW() WHERE id = $1",
        )
        .bind(id)
        .bind(if approve { "approved" } else { "rejected" })
        .bind(note)
        .execute(&self.pg)
        .await
        .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Ok(None);
        }
        self.get_ad_campaign(id).await
    }

    async fn set_ad_active(&self, id: i64, active: bool) -> Result<Option<AdCampaign>> {
        let res = sqlx::query("UPDATE ad_campaigns SET is_active = $2 WHERE id = $1")
            .bind(id)
            .bind(active)
            .execute(&self.pg)
            .await
            .map_err(db_err)?;
        if res.rows_affected() == 0 {
            return Ok(None);
        }
        self.get_ad_campaign(id).await
    }

    // ------------------------------------------------------------------
    // Admin console: ledger
    // ------------------------------------------------------------------

    async fn adjust_wallet(
        &self,
        tg_user_id: i64,
        balance: BalanceKind,
        delta_cents: i64,
        tx_id: &str,
        memo: &str,
    ) -> Result<WalletAccount> {
        if delta_cents == 0 {
            return Err(SousouError::Internal("adjustment amount must be non-zero".into()));
        }
        let kind = if delta_cents > 0 { "admin_credit" } else { "admin_debit" };
        let mut tx = self.pg.begin().await.map_err(db_err)?;
        let current = Self::lock_wallet(&mut tx, tg_user_id).await?;
        if !Self::insert_ledger(&mut tx, tx_id, tg_user_id, kind, balance, delta_cents, memo).await? {
            // Replayed request id: already applied once.
            tx.rollback().await.map_err(db_err)?;
            return self.get_wallet(tg_user_id).await;
        }
        let available = match balance {
            BalanceKind::Ad => current.ad_balance_cents,
            BalanceKind::Earning => current.earning_balance_cents,
        };
        if available + delta_cents < 0 {
            return Err(SousouError::InsufficientBalance {
                required: -delta_cents,
                available,
            });
        }
        let sql = match balance {
            // A manual ad credit is an offline top-up, so it counts as recharge.
            BalanceKind::Ad => {
                "UPDATE wallets SET ad_balance_cents = ad_balance_cents + $2, \
                 total_recharged_cents = total_recharged_cents + GREATEST($2, 0), updated_at = NOW() WHERE tg_user_id = $1"
            }
            BalanceKind::Earning => {
                "UPDATE wallets SET earning_balance_cents = earning_balance_cents + $2, updated_at = NOW() WHERE tg_user_id = $1"
            }
        };
        sqlx::query(sql)
            .bind(tg_user_id)
            .bind(delta_cents)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        self.get_wallet(tg_user_id).await
    }

    async fn list_wallets(&self, limit: usize) -> Result<Vec<WalletAccount>> {
        let rows = sqlx::query(
            "SELECT * FROM wallets ORDER BY (ad_balance_cents + earning_balance_cents) DESC, updated_at DESC LIMIT $1",
        )
        .bind(limit as i64)
        .fetch_all(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(rows.iter().map(Self::row_to_wallet).collect())
    }

    async fn list_wallet_transactions(&self, tg_user_id: Option<i64>, limit: usize) -> Result<Vec<WalletTransaction>> {
        let rows = sqlx::query(
            "SELECT tx_id, tg_user_id, tx_kind, amount_cents, balance_kind, memo, created_at FROM wallet_transactions \
             WHERE ($1::bigint IS NULL OR tg_user_id = $1) ORDER BY created_at DESC LIMIT $2",
        )
        .bind(tg_user_id)
        .bind(limit as i64)
        .fetch_all(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(rows
            .iter()
            .map(|r| WalletTransaction {
                tx_id: r.get("tx_id"),
                tg_user_id: r.get("tg_user_id"),
                tx_kind: r.get("tx_kind"),
                amount_cents: r.get("amount_cents"),
                balance_kind: r.get("balance_kind"),
                memo: r.get("memo"),
                created_at: r.get("created_at"),
            })
            .collect())
    }

    async fn finance_summary(&self) -> Result<FinanceSummary> {
        let row = sqlx::query(
            r#"
            SELECT
                (SELECT COALESCE(SUM(ad_balance_cents), 0)::bigint FROM wallets) AS ad_bal,
                (SELECT COALESCE(SUM(earning_balance_cents), 0)::bigint FROM wallets) AS earn_bal,
                (SELECT COALESCE(SUM(total_recharged_cents), 0)::bigint FROM wallets) AS recharged,
                (SELECT COALESCE(SUM(-amount_cents), 0)::bigint FROM wallet_transactions
                    WHERE tx_kind = 'ad_spend' AND created_at >= CURRENT_DATE) AS spend_today,
                (SELECT COUNT(*) FROM withdrawal_requests WHERE status = 'pending') AS wd_count,
                (SELECT COALESCE(SUM(amount_cents), 0)::bigint FROM withdrawal_requests WHERE status = 'pending') AS wd_cents,
                (SELECT COUNT(*) FROM ad_campaigns WHERE audit_status = 'pending') AS ads_pending,
                (SELECT COUNT(*) FROM content_reports WHERE status = 'open') AS reports_open,
                (SELECT COUNT(*) FROM tg_peers WHERE status = 'pending') AS peers_pending
            "#,
        )
        .fetch_one(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(FinanceSummary {
            total_ad_balance_cents: row.get("ad_bal"),
            total_earning_balance_cents: row.get("earn_bal"),
            total_recharged_cents: row.get("recharged"),
            ad_spend_today_cents: row.get("spend_today"),
            pending_withdrawals: row.get("wd_count"),
            pending_withdrawal_cents: row.get("wd_cents"),
            pending_ad_reviews: row.get("ads_pending"),
            open_reports: row.get("reports_open"),
            pending_peer_reviews: row.get("peers_pending"),
        })
    }

    // ------------------------------------------------------------------
    // Withdrawals
    // ------------------------------------------------------------------

    async fn create_withdrawal(
        &self,
        tg_user_id: i64,
        amount_cents: i64,
        chain: &str,
        address: &str,
    ) -> Result<WithdrawalRequest> {
        if amount_cents <= 0 {
            return Err(SousouError::Internal("withdrawal amount must be positive".into()));
        }
        let mut tx = self.pg.begin().await.map_err(db_err)?;
        let wallet = Self::lock_wallet(&mut tx, tg_user_id).await?;
        if wallet.earning_balance_cents < amount_cents {
            return Err(SousouError::InsufficientBalance {
                required: amount_cents,
                available: wallet.earning_balance_cents,
            });
        }
        sqlx::query("UPDATE wallets SET earning_balance_cents = earning_balance_cents - $2, updated_at = NOW() WHERE tg_user_id = $1")
            .bind(tg_user_id)
            .bind(amount_cents)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        let row = sqlx::query(
            "INSERT INTO withdrawal_requests (tg_user_id, amount_cents, chain, address) VALUES ($1,$2,$3,$4) RETURNING *",
        )
        .bind(tg_user_id)
        .bind(amount_cents)
        .bind(chain)
        .bind(address)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        let req = Self::row_to_withdrawal(&row);
        Self::insert_ledger(
            &mut tx,
            &format!("withdraw:{}", req.id),
            tg_user_id,
            "withdraw_request",
            BalanceKind::Earning,
            -amount_cents,
            &format!("withdrawal #{} to {} {}", req.id, chain, address),
        )
        .await?;
        tx.commit().await.map_err(db_err)?;
        Ok(req)
    }

    async fn list_withdrawals(&self, status: Option<&str>, tg_user_id: Option<i64>, limit: usize) -> Result<Vec<WithdrawalRequest>> {
        let rows = sqlx::query(
            "SELECT * FROM withdrawal_requests WHERE ($1::text IS NULL OR status = $1) AND ($2::bigint IS NULL OR tg_user_id = $2) \
             ORDER BY CASE WHEN status = 'pending' THEN 0 ELSE 1 END, created_at DESC LIMIT $3",
        )
        .bind(status)
        .bind(tg_user_id)
        .bind(limit as i64)
        .fetch_all(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(rows.iter().map(Self::row_to_withdrawal).collect())
    }

    async fn complete_withdrawal(&self, id: i64, payout_tx_hash: &str) -> Result<WithdrawalRequest> {
        let row = sqlx::query(
            "UPDATE withdrawal_requests SET status = 'paid', payout_tx_hash = $2, processed_at = NOW() \
             WHERE id = $1 AND status = 'pending' RETURNING *",
        )
        .bind(id)
        .bind(payout_tx_hash)
        .fetch_optional(&self.pg)
        .await
        .map_err(db_err)?;
        row.as_ref()
            .map(Self::row_to_withdrawal)
            .ok_or_else(|| SousouError::NotFound(format!("pending withdrawal #{id}")))
    }

    async fn reject_withdrawal(&self, id: i64, reason: &str) -> Result<WithdrawalRequest> {
        let mut tx = self.pg.begin().await.map_err(db_err)?;
        let row = sqlx::query(
            "UPDATE withdrawal_requests SET status = 'rejected', reject_reason = $2, processed_at = NOW() \
             WHERE id = $1 AND status = 'pending' RETURNING *",
        )
        .bind(id)
        .bind(reason)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        let Some(row) = row else {
            return Err(SousouError::NotFound(format!("pending withdrawal #{id}")));
        };
        let req = Self::row_to_withdrawal(&row);
        Self::lock_wallet(&mut tx, req.tg_user_id).await?;
        sqlx::query("UPDATE wallets SET earning_balance_cents = earning_balance_cents + $2, updated_at = NOW() WHERE tg_user_id = $1")
            .bind(req.tg_user_id)
            .bind(req.amount_cents)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        Self::insert_ledger(
            &mut tx,
            &format!("withdraw_refund:{id}"),
            req.tg_user_id,
            "withdraw_refund",
            BalanceKind::Earning,
            req.amount_cents,
            &format!("withdrawal #{id} rejected: {reason}"),
        )
        .await?;
        tx.commit().await.map_err(db_err)?;
        Ok(req)
    }

    // ------------------------------------------------------------------
    // Moderation
    // ------------------------------------------------------------------

    async fn create_report(&self, reporter_uid: Option<i64>, target: &str, reason: &str) -> Result<i64> {
        let row = sqlx::query("INSERT INTO content_reports (reporter_uid, target, reason) VALUES ($1,$2,$3) RETURNING id")
            .bind(reporter_uid)
            .bind(target)
            .bind(reason)
            .fetch_one(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(row.get("id"))
    }

    async fn list_reports(&self, status: Option<&str>, limit: usize) -> Result<Vec<ContentReport>> {
        let rows = sqlx::query(
            "SELECT * FROM content_reports WHERE ($1::text IS NULL OR status = $1) ORDER BY created_at DESC LIMIT $2",
        )
        .bind(status)
        .bind(limit as i64)
        .fetch_all(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(rows.iter().map(Self::row_to_report).collect())
    }

    async fn get_report(&self, id: i64) -> Result<Option<ContentReport>> {
        let row = sqlx::query("SELECT * FROM content_reports WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(row.as_ref().map(Self::row_to_report))
    }

    async fn resolve_report(&self, id: i64, status: &str, resolution: &str) -> Result<Option<ContentReport>> {
        let row = sqlx::query(
            "UPDATE content_reports SET status = $2, resolution = $3, resolved_at = NOW() WHERE id = $1 RETURNING *",
        )
        .bind(id)
        .bind(status)
        .bind(resolution)
        .fetch_optional(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(row.as_ref().map(Self::row_to_report))
    }

    async fn remove_blacklist_rule(&self, id: i64) -> Result<bool> {
        let row = sqlx::query("DELETE FROM blacklist_rules WHERE id = $1 RETURNING rule_type, pattern")
            .bind(id)
            .fetch_optional(&self.pg)
            .await
            .map_err(db_err)?;
        let Some(row) = row else {
            return Ok(false);
        };
        let rule_type: String = row.get("rule_type");
        let pattern: String = row.get("pattern");
        if rule_type == "peer_id" {
            if let Ok(pid) = pattern.parse::<i64>() {
                sqlx::query("UPDATE tg_peers SET status = 'active', updated_at = NOW() WHERE id = $1 AND status = 'blacklisted'")
                    .bind(pid)
                    .execute(&self.pg)
                    .await
                    .map_err(db_err)?;
            }
        } else if rule_type == "username" {
            sqlx::query("UPDATE tg_peers SET status = 'active', updated_at = NOW() WHERE LOWER(username) = LOWER($1) AND status = 'blacklisted'")
                .bind(pattern.trim_start_matches('@'))
                .execute(&self.pg)
                .await
                .map_err(db_err)?;
        }
        Ok(true)
    }

    async fn set_peer_status(&self, peer_id: i64, status: &str) -> Result<bool> {
        let res = sqlx::query("UPDATE tg_peers SET status = $2, updated_at = NOW() WHERE id = $1")
            .bind(peer_id)
            .bind(status)
            .execute(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(res.rows_affected() > 0)
    }

    async fn set_peer_nsfw(&self, peer_id: i64, is_nsfw: bool) -> Result<bool> {
        let r = sqlx::query("UPDATE tg_peers SET is_nsfw = $2 WHERE id = $1")
            .bind(peer_id)
            .bind(is_nsfw)
            .execute(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(r.rows_affected() > 0)
    }

    async fn find_peer_by_username(&self, username: &str) -> Result<Option<TgPeer>> {
        let row = sqlx::query("SELECT * FROM tg_peers WHERE LOWER(username) = LOWER($1) LIMIT 1")
            .bind(username.trim_start_matches('@'))
            .fetch_optional(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(row.as_ref().map(Self::row_to_peer))
    }

    async fn peer_content_stats(&self) -> Result<HashMap<i64, ContentStats>> {
        let rows = sqlx::query(
            "SELECT peer_id, COUNT(*) FILTER (WHERE NOT is_card) AS posts, \
                    COUNT(*) FILTER (WHERE NOT is_card AND (char_length(body) >= 30 OR doc_kind IN ('video','photo','file','audio','article'))) AS substantive, \
                    MAX(published_at) FILTER (WHERE NOT is_card) AS last_post, \
                    COALESCE(AVG(views) FILTER (WHERE NOT is_card), 0)::float8 AS avg_views, \
                    COUNT(*) FILTER (WHERE NOT is_card AND indexed_at - published_at >= INTERVAL '24 hours') AS mature_posts, \
                    COALESCE(AVG(views) FILTER (WHERE NOT is_card AND indexed_at - published_at >= INTERVAL '24 hours'), 0)::float8 AS mature_avg_views, \
                    COALESCE(SUM(impressions), 0)::bigint AS impressions, COALESCE(SUM(clicks), 0)::bigint AS clicks \
             FROM (SELECT *, doc_kind IN ('channel','group') AS is_card FROM indexed_documents WHERE peer_id IS NOT NULL) d \
             GROUP BY peer_id",
        )
        .fetch_all(&self.pg)
        .await
        .map_err(db_err)?;
        // Decoded with try_get: documents without a peer (peer_id NULL) once panicked here.
        Ok(rows
            .iter()
            .filter_map(|r| {
                Some((
                    r.try_get::<i64, _>("peer_id").ok()?,
                    ContentStats {
                        posts: r.try_get::<i64, _>("posts").ok()? as usize,
                        substantive: r.try_get::<i64, _>("substantive").ok()? as usize,
                        last_post: r.try_get("last_post").ok().flatten(),
                        avg_post_views: r.try_get("avg_views").unwrap_or(0.0),
                        mature_posts: r.try_get::<i64, _>("mature_posts").unwrap_or(0) as usize,
                        mature_avg_views: r.try_get("mature_avg_views").unwrap_or(0.0),
                        impressions: r.try_get::<i64, _>("impressions").unwrap_or(0).max(0) as u64,
                        clicks: r.try_get::<i64, _>("clicks").unwrap_or(0).max(0) as u64,
                    },
                ))
            })
            .collect())
    }

    async fn update_peer_quality(&self, updates: &[(i64, f64)]) -> Result<()> {
        if updates.is_empty() {
            return Ok(());
        }
        let ids: Vec<i64> = updates.iter().map(|u| u.0).collect();
        let scores: Vec<f64> = updates.iter().map(|u| u.1).collect();
        sqlx::query(
            "UPDATE tg_peers p SET quality_score = u.q FROM UNNEST($1::bigint[], $2::float8[]) AS u(id, q) WHERE p.id = u.id",
        )
        .bind(&ids)
        .bind(&scores)
        .execute(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn list_documents_by_simhash(&self, simhash: u64) -> Result<Vec<IndexedDocument>> {
        let rows = sqlx::query(
            "SELECT * FROM indexed_documents WHERE simhash = $1 AND peer_id IS NOT NULL AND doc_kind NOT IN ('channel','group') LIMIT 500",
        )
        .bind(simhash as i64)
        .fetch_all(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(rows.iter().map(Self::row_to_doc).collect())
    }

    async fn cross_posted_simhashes(&self, min_peers: usize) -> Result<Vec<u64>> {
        let rows = sqlx::query(
            "SELECT simhash FROM indexed_documents WHERE simhash <> 0 AND peer_id IS NOT NULL AND doc_kind NOT IN ('channel','group') \
             GROUP BY simhash HAVING COUNT(DISTINCT peer_id) >= $1",
        )
        .bind(min_peers as i64)
        .fetch_all(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(rows.iter().map(|r| r.get::<i64, _>("simhash") as u64).collect())
    }

    async fn find_peers_by_title(&self, title: &str) -> Result<Vec<TgPeer>> {
        let rows = sqlx::query("SELECT * FROM tg_peers WHERE title = $1 LIMIT 20")
            .bind(title)
            .fetch_all(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(rows.iter().map(Self::row_to_peer).collect())
    }

    async fn record_peer_review(&self, r: &PeerReview) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO peer_reviews (peer_id, verdict, reason_code, source, note, reviewed_at)
            VALUES ($1, $2, $3, $4, $5, NOW())
            ON CONFLICT (peer_id) DO UPDATE SET
                verdict = EXCLUDED.verdict, reason_code = EXCLUDED.reason_code,
                source = EXCLUDED.source, note = EXCLUDED.note, reviewed_at = NOW()
            "#,
        )
        .bind(r.peer_id)
        .bind(&r.verdict)
        .bind(&r.reason_code)
        .bind(&r.source)
        .bind(r.note.chars().take(500).collect::<String>())
        .execute(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn get_peer_review(&self, peer_id: i64) -> Result<Option<PeerReview>> {
        let row = sqlx::query("SELECT * FROM peer_reviews WHERE peer_id = $1")
            .bind(peer_id)
            .fetch_optional(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(row.map(|r| PeerReview {
            peer_id: r.get("peer_id"),
            verdict: r.get("verdict"),
            reason_code: r.get("reason_code"),
            source: r.get("source"),
            note: r.get("note"),
            reviewed_at: r.get("reviewed_at"),
        }))
    }

    async fn list_peer_document_ids(&self, peer_id: i64) -> Result<Vec<String>> {
        let rows = sqlx::query("SELECT doc_id FROM indexed_documents WHERE peer_id = $1")
            .bind(peer_id)
            .fetch_all(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(rows.iter().map(|r| r.get("doc_id")).collect())
    }

    async fn delete_documents(&self, doc_ids: &[String]) -> Result<usize> {
        if doc_ids.is_empty() {
            return Ok(0);
        }
        let res = sqlx::query("DELETE FROM indexed_documents WHERE doc_id = ANY($1)")
            .bind(doc_ids)
            .execute(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(res.rows_affected() as usize)
    }

    async fn search_peers_admin(
        &self,
        query: Option<&str>,
        status: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<PeerAdminView>> {
        let q = query.map(str::trim).filter(|q| !q.is_empty());
        let exact_id = q.and_then(|q| q.parse::<i64>().ok());
        let pattern = q.map(|q| format!("%{}%", escape_like(q.trim_start_matches('@'))));
        let rows = sqlx::query(
            r#"
            SELECT p.*, (SELECT COUNT(*) FROM indexed_documents d WHERE d.peer_id = p.id) AS doc_count,
                   r.verdict AS r_verdict, r.reason_code AS r_reason, r.source AS r_source,
                   r.note AS r_note, r.reviewed_at AS r_at
            FROM tg_peers p
            LEFT JOIN peer_reviews r ON r.peer_id = p.id
            WHERE ($1::text IS NULL OR p.title ILIKE $1 OR p.username ILIKE $1 OR p.id = $2)
              AND ($3::text IS NULL OR p.status = $3)
            ORDER BY p.updated_at DESC
            LIMIT $4 OFFSET $5
            "#,
        )
        .bind(pattern)
        .bind(exact_id)
        .bind(status)
        .bind(limit as i64)
        .bind(offset as i64)
        .fetch_all(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(rows
            .iter()
            .map(|r| PeerAdminView {
                peer: Self::row_to_peer(r),
                doc_count: r.get("doc_count"),
                review: r.get::<Option<String>, _>("r_verdict").map(|verdict| PeerReview {
                    peer_id: r.get("id"),
                    verdict,
                    reason_code: r.get("r_reason"),
                    source: r.get("r_source"),
                    note: r.get("r_note"),
                    reviewed_at: r.get("r_at"),
                }),
            })
            .collect())
    }

    // ------------------------------------------------------------------
    // Settings, audit, analytics
    // ------------------------------------------------------------------

    async fn get_setting(&self, key: &str) -> Result<Option<serde_json::Value>> {
        let row = sqlx::query("SELECT value FROM app_settings WHERE key = $1")
            .bind(key)
            .fetch_optional(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(row.map(|r| r.get("value")))
    }

    async fn put_setting(&self, key: &str, value: &serde_json::Value) -> Result<()> {
        sqlx::query(
            "INSERT INTO app_settings (key, value) VALUES ($1, $2) \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
        )
        .bind(key)
        .bind(value)
        .execute(&self.pg)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn append_audit_log(&self, action: &str, target: &str, detail: &serde_json::Value) -> Result<()> {
        sqlx::query("INSERT INTO admin_audit_log (action, target, detail) VALUES ($1, $2, $3)")
            .bind(action)
            .bind(target)
            .bind(detail)
            .execute(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    async fn list_audit_log(&self, limit: usize) -> Result<Vec<AdminAuditEntry>> {
        let rows = sqlx::query("SELECT * FROM admin_audit_log ORDER BY id DESC LIMIT $1")
            .bind(limit as i64)
            .fetch_all(&self.pg)
            .await
            .map_err(db_err)?;
        Ok(rows
            .iter()
            .map(|r| AdminAuditEntry {
                id: r.get("id"),
                action: r.get("action"),
                target: r.get("target"),
                detail: r.get("detail"),
                created_at: r.get("created_at"),
            })
            .collect())
    }

    async fn query_analytics(&self, days: u32, top_n: usize) -> Result<QueryAnalytics> {
        let days = days.clamp(1, 90);
        let since = Utc::now() - chrono::Duration::days(days as i64);
        let totals = sqlx::query(
            r#"
            SELECT COUNT(*) AS total,
                   COUNT(DISTINCT tg_user_id) AS users,
                   COALESCE(AVG(latency_ms), 0)::float8 AS avg_latency,
                   COALESCE(AVG((result_count = 0)::int), 0)::float8 AS zero_rate
            FROM search_logs WHERE created_at >= $1
            "#,
        )
        .bind(since)
        .fetch_one(&self.pg)
        .await
        .map_err(db_err)?;

        let daily = sqlx::query(
            r#"
            SELECT to_char(date_trunc('day', created_at AT TIME ZONE 'UTC'), 'YYYY-MM-DD') AS day,
                   COUNT(*) AS queries,
                   COUNT(DISTINCT tg_user_id) AS users,
                   COALESCE(SUM((result_count = 0)::int), 0)::bigint AS zero_result
            FROM search_logs WHERE created_at >= $1
            GROUP BY 1 ORDER BY 1
            "#,
        )
        .bind(since)
        .fetch_all(&self.pg)
        .await
        .map_err(db_err)?
        .iter()
        .map(|r| DailyQueryStat {
            day: r.get("day"),
            queries: r.get("queries"),
            users: r.get("users"),
            zero_result: r.get("zero_result"),
        })
        .collect();

        let query_stats = |zero_only: bool| {
            let sql = if zero_only {
                "SELECT LOWER(TRIM(query_raw)) AS q, COUNT(*) AS c, COALESCE(AVG(result_count), 0)::float8 AS avg_results \
                 FROM search_logs WHERE created_at >= $1 AND TRIM(query_raw) <> '' AND result_count = 0 \
                 GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT $2"
            } else {
                "SELECT LOWER(TRIM(query_raw)) AS q, COUNT(*) AS c, COALESCE(AVG(result_count), 0)::float8 AS avg_results \
                 FROM search_logs WHERE created_at >= $1 AND TRIM(query_raw) <> '' \
                 GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT $2"
            };
            let pg = self.pg.clone();
            async move {
                sqlx::query(sql)
                    .bind(since)
                    .bind(top_n as i64)
                    .fetch_all(&pg)
                    .await
                    .map_err(db_err)
                    .map(|rows| {
                        rows.iter()
                            .map(|r| QueryStat {
                                query: r.get("q"),
                                count: r.get("c"),
                                avg_results: r.get("avg_results"),
                            })
                            .collect::<Vec<_>>()
                    })
            }
        };
        let top_queries = query_stats(false).await?;
        let zero_result_queries = query_stats(true).await?;

        let by_bot = sqlx::query(
            "SELECT bot_username, COUNT(*) AS c FROM search_logs WHERE created_at >= $1 GROUP BY 1 ORDER BY 2 DESC",
        )
        .bind(since)
        .fetch_all(&self.pg)
        .await
        .map_err(db_err)?
        .iter()
        .map(|r| (r.get::<String, _>("bot_username"), r.get::<i64, _>("c")))
        .collect();

        Ok(QueryAnalytics {
            days,
            total_queries: totals.get("total"),
            unique_users: totals.get("users"),
            avg_latency_ms: totals.get("avg_latency"),
            zero_result_rate: totals.get("zero_rate"),
            daily,
            top_queries,
            zero_result_queries,
            by_bot,
        })
    }
}

// Keep DateTime import used cleanly
const _: fn() -> DateTime<Utc> = Utc::now;
