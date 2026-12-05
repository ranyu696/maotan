use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use dashmap::DashMap;
use parking_lot::RwLock;
use sousou_core::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

pub struct MemoryStorage {
    user_adult: DashMap<i64, (u64, u64)>,
    peers: DashMap<i64, TgPeer>,
    docs: DashMap<String, IndexedDocument>,
    edges: RwLock<HashMap<(i64, i64, EdgeKind), f64>>,
    user_clicks: DashMap<i64, HashMap<DocKind, u64>>,
    user_queries: DashMap<i64, Vec<String>>,
    crawl_queue: RwLock<Vec<(i64, CrawlTask, String)>>,
    seen_targets: DashMap<String, bool>,
    accounts: DashMap<String, CrawlerAccount>,
    blacklist: RwLock<Vec<(i64, String, String, String)>>,
    groups: DashMap<i64, GroupSettings>,
    group_daily_uv: DashMap<(i64, String), HashSet<i64>>,
    ads: DashMap<i64, AdCampaign>,
    wallets: DashMap<i64, WalletAccount>,
    seen_txs: DashMap<String, bool>,
    next_id: AtomicI64,
    queries_today: AtomicU64,
    // --- admin console state ---
    /// Serializes every multi-step balance mutation (no awaits are held across it).
    money_lock: parking_lot::Mutex<()>,
    /// campaign id -> (spend day, sub-cent remainder in millicents)
    ad_billing: DashMap<i64, (NaiveDate, i32)>,
    ledger: RwLock<Vec<WalletTransaction>>,
    withdrawals: RwLock<Vec<WithdrawalRequest>>,
    reports: RwLock<Vec<ContentReport>>,
    settings: DashMap<String, serde_json::Value>,
    audit: RwLock<Vec<AdminAuditEntry>>,
    search_logs: RwLock<Vec<MemSearchLog>>,
    crawl_finished_at: DashMap<String, DateTime<Utc>>,
    peer_reviews: DashMap<i64, PeerReview>,
}

#[derive(Clone)]
struct MemSearchLog {
    at: DateTime<Utc>,
    tg_user_id: Option<i64>,
    bot_username: String,
    query: String,
    result_count: usize,
    latency_ms: u64,
}

const MEM_SEARCH_LOG_CAP: usize = 50_000;

impl Default for MemoryStorage {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryStorage {
    pub fn new() -> Self {
        Self {
            peers: DashMap::new(),
            docs: DashMap::new(),
            edges: RwLock::new(HashMap::new()),
            user_clicks: DashMap::new(),
            user_adult: DashMap::new(),
            user_queries: DashMap::new(),
            crawl_queue: RwLock::new(Vec::new()),
            seen_targets: DashMap::new(),
            accounts: DashMap::new(),
            blacklist: RwLock::new(Vec::new()),
            groups: DashMap::new(),
            group_daily_uv: DashMap::new(),
            ads: DashMap::new(),
            wallets: DashMap::new(),
            seen_txs: DashMap::new(),
            next_id: AtomicI64::new(1),
            queries_today: AtomicU64::new(0),
            money_lock: parking_lot::Mutex::new(()),
            ad_billing: DashMap::new(),
            ledger: RwLock::new(Vec::new()),
            withdrawals: RwLock::new(Vec::new()),
            reports: RwLock::new(Vec::new()),
            settings: DashMap::new(),
            audit: RwLock::new(Vec::new()),
            search_logs: RwLock::new(Vec::new()),
            crawl_finished_at: DashMap::new(),
            peer_reviews: DashMap::new(),
        }
    }

    fn today() -> NaiveDate {
        Utc::now().date_naive()
    }

    /// Spend counted against today's budget (0 once the stored spend day is past).
    fn effective_spent_today(&self, ad: &AdCampaign) -> i32 {
        match self.ad_billing.get(&ad.id) {
            Some(b) if b.0 == Self::today() => ad.spent_today_cents,
            Some(_) => 0,
            None => ad.spent_today_cents,
        }
    }

    fn with_effective_spend(&self, ad: &AdCampaign) -> AdCampaign {
        let mut out = ad.clone();
        out.spent_today_cents = self.effective_spent_today(ad);
        out
    }

    /// Appends a ledger row; false when `tx_id` was already recorded. Caller holds `money_lock`.
    fn push_ledger(
        &self,
        tx_id: &str,
        tg_user_id: i64,
        tx_kind: &str,
        balance: BalanceKind,
        amount_cents: i64,
        memo: &str,
    ) -> bool {
        if self.seen_txs.insert(tx_id.to_string(), true).is_some() {
            return false;
        }
        self.ledger.write().push(WalletTransaction {
            tx_id: tx_id.to_string(),
            tg_user_id,
            tx_kind: tx_kind.to_string(),
            amount_cents,
            balance_kind: balance.as_str().to_string(),
            memo: memo.to_string(),
            created_at: Utc::now(),
        });
        true
    }

    /// Adds to an aggregated ledger row (created on first use). Caller holds `money_lock`.
    fn bump_ledger(&self, tx_id: &str, tg_user_id: i64, tx_kind: &str, balance: BalanceKind, delta: i64, memo: &str) {
        let mut ledger = self.ledger.write();
        if let Some(row) = ledger.iter_mut().find(|t| t.tx_id == tx_id) {
            row.amount_cents += delta;
            return;
        }
        self.seen_txs.insert(tx_id.to_string(), true);
        ledger.push(WalletTransaction {
            tx_id: tx_id.to_string(),
            tg_user_id,
            tx_kind: tx_kind.to_string(),
            amount_cents: delta,
            balance_kind: balance.as_str().to_string(),
            memo: memo.to_string(),
            created_at: Utc::now(),
        });
    }

    fn wallet_mut(&self, tg_user_id: i64) -> dashmap::mapref::one::RefMut<'_, i64, WalletAccount> {
        self.wallets.entry(tg_user_id).or_insert_with(|| WalletAccount {
            tg_user_id,
            ..Default::default()
        })
    }
}

#[async_trait]
impl StorageRepository for MemoryStorage {
    async fn upsert_peer(&self, peer: &TgPeer) -> Result<()> {
        let mut next = peer.clone();
        if let Some(existing) = self.peers.get(&peer.id) {
            // Like the SQL upsert: moderation state and crawl progress survive a recrawl.
            next.status = existing.status.clone();
            next.tgcred_score = existing.tgcred_score;
            next.quality_score = existing.quality_score;
            next.impersonation_risk = existing.impersonation_risk;
            next.last_crawled_msg_id = next.last_crawled_msg_id.max(existing.last_crawled_msg_id);
        }
        self.peers.insert(peer.id, next);
        Ok(())
    }

    async fn get_peer(&self, peer_id: i64) -> Result<Option<TgPeer>> {
        Ok(self.peers.get(&peer_id).map(|v| v.clone()))
    }

    async fn get_peers_batch(&self, peer_ids: &[i64]) -> Result<HashMap<i64, TgPeer>> {
        let mut out = HashMap::with_capacity(peer_ids.len());
        for id in peer_ids {
            if let Some(p) = self.peers.get(id) {
                out.insert(*id, p.clone());
            }
        }
        Ok(out)
    }

    async fn list_all_peers(&self) -> Result<Vec<TgPeer>> {
        Ok(self
            .peers
            .iter()
            .filter(|e| matches!(e.status.as_str(), "active" | "pending"))
            .map(|e| e.value().clone())
            .collect())
    }

    async fn update_peer_scores(&self, updates: &[(i64, f64, bool)]) -> Result<()> {
        for (peer_id, cred, scam_risk) in updates {
            if let Some(mut p) = self.peers.get_mut(peer_id) {
                p.tgcred_score = *cred;
                p.impersonation_risk = *scam_risk;
                p.updated_at = Utc::now();
            }
        }
        Ok(())
    }

    async fn record_graph_edge(&self, edge: &GraphEdge) -> Result<()> {
        let mut g = self.edges.write();
        let entry = g
            .entry((edge.src_peer_id, edge.dst_peer_id, edge.edge_kind))
            .or_insert(0.0);
        *entry = (*entry + edge.weight).min(10.0);
        Ok(())
    }

    async fn list_graph_edges(&self) -> Result<Vec<GraphEdge>> {
        let g = self.edges.read();
        Ok(g.iter()
            .map(|((src, dst, kind), w)| GraphEdge {
                src_peer_id: *src,
                dst_peer_id: *dst,
                edge_kind: *kind,
                weight: *w,
            })
            .collect())
    }

    async fn upsert_document(&self, doc: &IndexedDocument) -> Result<()> {
        self.docs.insert(doc.doc_id.clone(), doc.clone());
        Ok(())
    }

    async fn get_document(&self, doc_id: &str) -> Result<Option<IndexedDocument>> {
        Ok(self.docs.get(doc_id).map(|d| d.clone()))
    }

    async fn list_peer_top_documents(&self, peer_id: i64, limit: usize) -> Result<Vec<IndexedDocument>> {
        let mut items: Vec<IndexedDocument> = self
            .docs
            .iter()
            .filter(|e| e.value().peer_id == peer_id && e.value().doc_kind != DocKind::Channel && e.value().doc_kind != DocKind::Group)
            .map(|e| e.value().clone())
            .collect();
        items.sort_by(|a, b| b.views.cmp(&a.views).then_with(|| b.published_at.cmp(&a.published_at)));
        items.truncate(limit);
        Ok(items)
    }

    async fn record_click(&self, doc_id: &str, tg_user_id: Option<i64>, kind: DocKind) -> Result<()> {
        let mut adult = None;
        if let Some(mut d) = self.docs.get_mut(doc_id) {
            d.clicks += 1;
            adult = Some(d.is_nsfw || self.peers.get(&d.peer_id).is_some_and(|p| p.is_nsfw));
        }
        if let Some(uid) = tg_user_id {
            {
                let mut prefs = self.user_clicks.entry(uid).or_default();
                *prefs.entry(kind).or_insert(0) += 1;
            }
            if let Some(adult) = adult {
                self.record_adult_signal(uid, adult, if adult { 2 } else { 1 }).await?;
            }
        }
        Ok(())
    }

    async fn record_adult_signal(&self, tg_user_id: i64, adult: bool, weight: u32) -> Result<()> {
        let mut e = self.user_adult.entry(tg_user_id).or_insert((0, 0));
        if adult {
            e.0 += weight as u64;
        } else {
            e.1 += weight as u64;
        }
        if e.0 + e.1 > 200 {
            *e = (e.0 / 2, e.1 / 2);
        }
        Ok(())
    }

    async fn get_adult_affinity(&self, tg_user_id: i64) -> Result<f64> {
        let (a, c) = self.user_adult.get(&tg_user_id).map(|e| *e).unwrap_or((0, 0));
        Ok((a as f64 + 1.0) / ((a + c) as f64 + 2.0))
    }

    async fn record_impressions(&self, doc_ids: &[String]) -> Result<()> {
        for id in doc_ids {
            if let Some(mut d) = self.docs.get_mut(id) {
                d.impressions += 1;
            }
        }
        Ok(())
    }

    async fn get_user_category_affinity(&self, tg_user_id: i64) -> Result<HashMap<DocKind, f64>> {
        let Some(counts) = self.user_clicks.get(&tg_user_id) else {
            return Ok(HashMap::new());
        };
        let total: u64 = counts.values().sum();
        if total == 0 {
            return Ok(HashMap::new());
        }
        Ok(counts
            .iter()
            .map(|(k, v)| (*k, *v as f64 / total as f64))
            .collect())
    }

    async fn enqueue_crawl_task(&self, task: CrawlTask) -> Result<bool> {
        let key = task.target.trim().to_ascii_lowercase();
        if self.seen_targets.insert(key, true).is_some() {
            return Ok(false);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut q = self.crawl_queue.write();
        q.push((id, task, "queued".to_string()));
        q.sort_by(|a, b| b.1.priority.cmp(&a.1.priority));
        Ok(true)
    }

    async fn pop_crawl_task(&self) -> Result<Option<CrawlTask>> {
        let mut q = self.crawl_queue.write();
        if let Some(item) = q.iter_mut().find(|x| x.2 == "queued") {
            item.2 = "processing".to_string();
            self.crawl_finished_at.insert(item.1.target.to_ascii_lowercase(), Utc::now());
            return Ok(Some(item.1.clone()));
        }
        Ok(None)
    }

    async fn finish_crawl_task(&self, task: &CrawlTask, state: &str, _reason: Option<&str>) -> Result<()> {
        let key = task.target.trim().to_ascii_lowercase();
        let mut q = self.crawl_queue.write();
        match q.iter_mut().find(|x| x.1.target.trim().to_ascii_lowercase() == key) {
            Some(item) => item.2 = state.to_string(),
            None => {
                self.seen_targets.insert(key.clone(), true);
                q.push((self.next_id.fetch_add(1, Ordering::Relaxed), task.clone(), state.to_string()));
            }
        }
        self.crawl_finished_at.insert(key, Utc::now());
        Ok(())
    }

    async fn requeue_stale_crawls(&self, older_than_hours: i64, limit: usize) -> Result<usize> {
        let now = Utc::now();
        let cutoff = now - Duration::hours(older_than_hours.max(0));
        let stuck = now - Duration::hours(1);
        let mut q = self.crawl_queue.write();
        let mut n = 0;
        for item in q.iter_mut() {
            if n >= limit || !item.1.target.starts_with('@') {
                continue;
            }
            let at = self
                .crawl_finished_at
                .get(&item.1.target.to_ascii_lowercase())
                .map(|t| *t)
                .unwrap_or(now);
            let due = match item.2.as_str() {
                "indexed" | "failed" => at < cutoff || (older_than_hours == 0 && at <= now),
                "processing" => at < stuck,
                _ => false,
            };
            if due {
                item.2 = "queued".to_string();
                n += 1;
            }
        }
        q.sort_by(|a, b| b.1.priority.cmp(&a.1.priority));
        Ok(n)
    }

    async fn list_submissions(&self, limit: usize) -> Result<Vec<(i64, CrawlTask, String)>> {
        let q = self.crawl_queue.read();
        Ok(q.iter().take(limit).cloned().collect())
    }

    async fn list_crawler_accounts(&self) -> Result<Vec<CrawlerAccount>> {
        Ok(self.accounts.iter().map(|a| a.value().clone()).collect())
    }

    async fn upsert_crawler_account(&self, account: &CrawlerAccount) -> Result<()> {
        self.accounts.insert(account.id.clone(), account.clone());
        Ok(())
    }

    async fn find_stale_resident_peers(&self, inactive_days: i64) -> Result<Vec<TgPeer>> {
        let cutoff = Utc::now() - Duration::days(inactive_days);
        Ok(self
            .peers
            .iter()
            .filter(|p| {
                p.resident_account_id.is_some()
                    && p.last_message_at.map(|t| t < cutoff).unwrap_or(true)
            })
            .map(|p| p.value().clone())
            .collect())
    }

    async fn is_peer_blacklisted(&self, peer_id: i64, username: Option<&str>) -> Result<bool> {
        let rules = self.blacklist.read();
        let pid_str = peer_id.to_string();
        let uname = username.unwrap_or_default().to_ascii_lowercase();
        Ok(rules.iter().any(|(_, rtype, pat, _)| match rtype.as_str() {
            "peer_id" => pat == &pid_str,
            "username" => !uname.is_empty() && pat.to_ascii_lowercase() == uname,
            _ => false,
        }))
    }

    async fn add_blacklist_rule(&self, rule_type: &str, pattern: &str, reason: &str) -> Result<()> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut rules = self.blacklist.write();
        if !rules.iter().any(|(_, _, p, _)| p == pattern) {
            rules.push((id, rule_type.to_string(), pattern.to_string(), reason.to_string()));
        }
        if rule_type == "peer_id" {
            if let Ok(pid) = pattern.parse::<i64>() {
                if let Some(mut p) = self.peers.get_mut(&pid) {
                    p.status = "blacklisted".to_string();
                }
            }
        } else if rule_type == "username" {
            let uname = pattern.trim_start_matches('@').to_ascii_lowercase();
            for mut p in self.peers.iter_mut() {
                if p.username.as_deref().map(|u| u.to_ascii_lowercase()) == Some(uname.clone()) {
                    p.status = "blacklisted".to_string();
                }
            }
        }
        Ok(())
    }

    async fn list_blacklist_rules(&self) -> Result<Vec<(i64, String, String, String)>> {
        Ok(self.blacklist.read().clone())
    }

    async fn upsert_group_settings(&self, settings: &GroupSettings) -> Result<()> {
        self.groups.insert(settings.chat_id, settings.clone());
        Ok(())
    }

    async fn get_group_settings(&self, chat_id: i64) -> Result<Option<GroupSettings>> {
        Ok(self.groups.get(&chat_id).map(|g| g.clone()))
    }

    async fn record_group_search_uv(
        &self,
        group_id: i64,
        searcher_uid: i64,
        reward_cents: i64,
    ) -> Result<bool> {
        let Some(group) = self.groups.get(&group_id) else {
            return Ok(false);
        };
        let owner_uid = group.owner_tg_uid;
        drop(group);
        if owner_uid == searcher_uid {
            return Ok(false);
        }
        let day = Utc::now().format("%Y-%m-%d").to_string();
        let mut set = self.group_daily_uv.entry((group_id, day)).or_default();
        if !set.insert(searcher_uid) {
            return Ok(false);
        }
        drop(set);
        let _guard = self.money_lock.lock();
        {
            let mut w = self.wallet_mut(owner_uid);
            w.earning_balance_cents += reward_cents;
            w.total_earned_cents += reward_cents;
        }
        let day = Utc::now().format("%Y-%m-%d").to_string();
        self.bump_ledger(
            &format!("uv:{group_id}:{day}"),
            owner_uid,
            "group_uv_reward",
            BalanceKind::Earning,
            reward_cents,
            &format!("group {group_id} UV rewards {day}"),
        );
        Ok(true)
    }

    async fn list_active_ads(&self, include_nsfw: bool) -> Result<Vec<AdCampaign>> {
        Ok(self
            .ads
            .iter()
            .filter(|a| {
                let c = a.value();
                let owner_can_pay = !c.is_wallet_billed()
                    || self
                        .wallets
                        .get(&c.owner_tg_uid)
                        .map(|w| w.ad_balance_cents > 0)
                        .unwrap_or(false);
                c.is_active
                    && c.audit_status == "approved"
                    && self.effective_spent_today(c) < c.daily_budget_cents
                    && (include_nsfw || !c.is_nsfw)
                    && owner_can_pay
            })
            .map(|a| self.with_effective_spend(a.value()))
            .collect())
    }

    async fn create_ad_campaign(&self, mut ad: AdCampaign) -> Result<i64> {
        let id = if ad.id > 0 {
            // Keep the shared counter ahead of explicit ids so later auto ids never collide.
            self.next_id.fetch_max(ad.id + 1, Ordering::Relaxed);
            ad.id
        } else {
            self.next_id.fetch_add(1, Ordering::Relaxed)
        };
        ad.id = id;
        self.ads.insert(id, ad);
        Ok(id)
    }

    async fn charge_ad_impression(&self, campaign_id: i64) -> Result<()> {
        let _guard = self.money_lock.lock();
        let Some(ad) = self.ads.get(&campaign_id).map(|a| a.clone()) else {
            return Ok(());
        };
        let today = Self::today();
        let (day, remainder) = self.ad_billing.get(&campaign_id).map(|b| *b).unwrap_or((today, 0));
        let acc = remainder as i64 + ad.bid_cpm_cents.max(0) as i64;
        let due_cents = acc / 1000;
        let new_remainder = (acc % 1000) as i32;

        let charged = if ad.is_wallet_billed() && due_cents > 0 {
            let charged = {
                let mut w = self.wallet_mut(ad.owner_tg_uid);
                let charged = due_cents.min(w.ad_balance_cents.max(0));
                w.ad_balance_cents -= charged;
                charged
            };
            if charged > 0 {
                self.bump_ledger(
                    &format!("adspend:{campaign_id}:{today}"),
                    ad.owner_tg_uid,
                    "ad_spend",
                    BalanceKind::Ad,
                    -charged,
                    &format!("campaign #{campaign_id} daily spend"),
                );
            }
            charged
        } else {
            due_cents
        };

        if let Some(mut a) = self.ads.get_mut(&campaign_id) {
            a.impressions += 1;
            a.spent_today_cents = if day == today { a.spent_today_cents + charged as i32 } else { charged as i32 };
            a.total_spent_cents += charged;
        }
        self.ad_billing.insert(campaign_id, (today, new_remainder));
        Ok(())
    }

    async fn record_ad_click(&self, campaign_id: i64) -> Result<Option<String>> {
        if let Some(mut ad) = self.ads.get_mut(&campaign_id) {
            ad.clicks += 1;
            return Ok(Some(ad.target_url.clone()));
        }
        Ok(None)
    }

    async fn get_wallet(&self, tg_user_id: i64) -> Result<WalletAccount> {
        Ok(self
            .wallets
            .get(&tg_user_id)
            .map(|w| w.clone())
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
        let _guard = self.money_lock.lock();
        if self.push_ledger(tx_id, tg_user_id, "usdt_deposit", BalanceKind::Ad, cents, memo) {
            let mut w = self.wallet_mut(tg_user_id);
            w.ad_balance_cents += cents;
            w.total_recharged_cents += cents;
        }
        Ok(self.wallet_mut(tg_user_id).clone())
    }

    async fn swap_earning_to_ad_balance(&self, tg_user_id: i64, cents: i64) -> Result<WalletAccount> {
        if cents <= 0 {
            return Err(SousouError::Internal("swap amount must be positive".into()));
        }
        let _guard = self.money_lock.lock();
        let updated = {
            let mut w = self.wallet_mut(tg_user_id);
            if w.earning_balance_cents < cents {
                return Err(SousouError::InsufficientBalance {
                    required: cents,
                    available: w.earning_balance_cents,
                });
            }
            w.earning_balance_cents -= cents;
            w.ad_balance_cents += cents;
            w.clone()
        };
        let swap_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.push_ledger(&format!("swap:{swap_id}:out"), tg_user_id, "earning_to_ad_swap", BalanceKind::Earning, -cents, "1:1 swap to ad balance");
        self.push_ledger(&format!("swap:{swap_id}:in"), tg_user_id, "earning_to_ad_swap", BalanceKind::Ad, cents, "1:1 swap from earnings");
        Ok(updated)
    }

    async fn record_search_log(
        &self,
        tg_user_id: Option<i64>,
        _source_group_id: Option<i64>,
        bot_username: &str,
        query: &str,
        _category: &str,
        result_count: usize,
        latency_ms: u64,
        _chat_type: &str,
    ) -> Result<()> {
        self.queries_today.fetch_add(1, Ordering::Relaxed);
        {
            let mut logs = self.search_logs.write();
            if logs.len() >= MEM_SEARCH_LOG_CAP {
                logs.drain(..MEM_SEARCH_LOG_CAP / 10);
            }
            logs.push(MemSearchLog {
                at: Utc::now(),
                tg_user_id,
                bot_username: bot_username.to_string(),
                query: query.to_string(),
                result_count,
                latency_ms,
            });
        }
        if let Some(uid) = tg_user_id {
            let trimmed = query.trim();
            if !trimmed.is_empty() {
                let mut list = self.user_queries.entry(uid).or_default();
                list.retain(|q| q != trimmed);
                list.insert(0, trimmed.to_string());
                list.truncate(10);
            }
        }
        Ok(())
    }

    async fn put_query_token(&self, token: &str, query: &str) -> Result<()> {
        self.settings.insert(format!("qtok:{token}"), serde_json::Value::String(query.to_string()));
        Ok(())
    }

    async fn get_query_token(&self, token: &str) -> Result<Option<String>> {
        Ok(self
            .settings
            .get(&format!("qtok:{token}"))
            .and_then(|v| v.as_str().map(str::to_string)))
    }

    async fn get_user_recent_queries(&self, tg_user_id: i64, limit: usize) -> Result<Vec<String>> {
        Ok(self
            .user_queries
            .get(&tg_user_id)
            .map(|v| v.iter().take(limit).cloned().collect())
            .unwrap_or_default())
    }

    async fn get_metrics(&self) -> Result<SystemMetrics> {
        let total_videos = self
            .docs
            .iter()
            .filter(|d| d.value().doc_kind == DocKind::Video)
            .count();
        let queued = self
            .crawl_queue
            .read()
            .iter()
            .filter(|x| x.2 == "queued")
            .count();
        let healthy_accounts = self
            .accounts
            .iter()
            .filter(|a| a.value().status == "healthy")
            .count();
        let active_ads = self.ads.iter().filter(|a| a.value().is_active).count();

        Ok(SystemMetrics {
            total_peers: self.peers.len(),
            total_documents: self.docs.len(),
            total_videos,
            queued_crawl_tasks: queued,
            healthy_crawler_accounts: healthy_accounts,
            active_ad_campaigns: active_ads,
            queries_today: self.queries_today.load(Ordering::Relaxed),
        })
    }

    // ------------------------------------------------------------------
    // Admin console
    // ------------------------------------------------------------------

    async fn list_ads_admin(&self, audit_status: Option<&str>, limit: usize) -> Result<Vec<AdCampaign>> {
        let mut ads: Vec<AdCampaign> = self
            .ads
            .iter()
            .filter(|a| audit_status.map(|st| a.audit_status == st).unwrap_or(true))
            .map(|a| self.with_effective_spend(a.value()))
            .collect();
        ads.sort_by(|a, b| b.id.cmp(&a.id));
        ads.truncate(limit);
        Ok(ads)
    }

    async fn get_ad_campaign(&self, id: i64) -> Result<Option<AdCampaign>> {
        Ok(self.ads.get(&id).map(|a| self.with_effective_spend(a.value())))
    }

    async fn review_ad_campaign(&self, id: i64, approve: bool, note: &str) -> Result<Option<AdCampaign>> {
        let Some(mut ad) = self.ads.get_mut(&id) else {
            return Ok(None);
        };
        ad.audit_status = if approve { "approved" } else { "rejected" }.to_string();
        ad.review_note = note.to_string();
        drop(ad);
        self.get_ad_campaign(id).await
    }

    async fn set_ad_active(&self, id: i64, active: bool) -> Result<Option<AdCampaign>> {
        let Some(mut ad) = self.ads.get_mut(&id) else {
            return Ok(None);
        };
        ad.is_active = active;
        drop(ad);
        self.get_ad_campaign(id).await
    }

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
        let _guard = self.money_lock.lock();
        if self.seen_txs.contains_key(tx_id) {
            return Ok(self.wallet_mut(tg_user_id).clone());
        }
        {
            let mut w = self.wallet_mut(tg_user_id);
            let available = match balance {
                BalanceKind::Ad => w.ad_balance_cents,
                BalanceKind::Earning => w.earning_balance_cents,
            };
            if available + delta_cents < 0 {
                return Err(SousouError::InsufficientBalance {
                    required: -delta_cents,
                    available,
                });
            }
            match balance {
                BalanceKind::Ad => {
                    w.ad_balance_cents += delta_cents;
                    w.total_recharged_cents += delta_cents.max(0);
                }
                BalanceKind::Earning => w.earning_balance_cents += delta_cents,
            }
        }
        let kind = if delta_cents > 0 { "admin_credit" } else { "admin_debit" };
        self.push_ledger(tx_id, tg_user_id, kind, balance, delta_cents, memo);
        Ok(self.wallet_mut(tg_user_id).clone())
    }

    async fn list_wallets(&self, limit: usize) -> Result<Vec<WalletAccount>> {
        let mut all: Vec<WalletAccount> = self.wallets.iter().map(|w| w.clone()).collect();
        all.sort_by_key(|w| std::cmp::Reverse(w.ad_balance_cents + w.earning_balance_cents));
        all.truncate(limit);
        Ok(all)
    }

    async fn list_wallet_transactions(&self, tg_user_id: Option<i64>, limit: usize) -> Result<Vec<WalletTransaction>> {
        Ok(self
            .ledger
            .read()
            .iter()
            .rev()
            .filter(|t| tg_user_id.map(|u| t.tg_user_id == u).unwrap_or(true))
            .take(limit)
            .cloned()
            .collect())
    }

    async fn finance_summary(&self) -> Result<FinanceSummary> {
        let today = Self::today();
        let mut out = FinanceSummary::default();
        for w in self.wallets.iter() {
            out.total_ad_balance_cents += w.ad_balance_cents;
            out.total_earning_balance_cents += w.earning_balance_cents;
            out.total_recharged_cents += w.total_recharged_cents;
        }
        out.ad_spend_today_cents = self
            .ledger
            .read()
            .iter()
            .filter(|t| t.tx_kind == "ad_spend" && t.created_at.date_naive() == today)
            .map(|t| -t.amount_cents)
            .sum();
        for w in self.withdrawals.read().iter().filter(|w| w.status == "pending") {
            out.pending_withdrawals += 1;
            out.pending_withdrawal_cents += w.amount_cents;
        }
        out.pending_ad_reviews = self.ads.iter().filter(|a| a.audit_status == "pending").count() as i64;
        out.open_reports = self.reports.read().iter().filter(|r| r.status == "open").count() as i64;
        out.pending_peer_reviews = self.peers.iter().filter(|p| p.status == "pending").count() as i64;
        Ok(out)
    }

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
        let _guard = self.money_lock.lock();
        {
            let mut w = self.wallet_mut(tg_user_id);
            if w.earning_balance_cents < amount_cents {
                return Err(SousouError::InsufficientBalance {
                    required: amount_cents,
                    available: w.earning_balance_cents,
                });
            }
            w.earning_balance_cents -= amount_cents;
        }
        let req = WithdrawalRequest {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            tg_user_id,
            amount_cents,
            chain: chain.to_string(),
            address: address.to_string(),
            status: "pending".into(),
            payout_tx_hash: None,
            reject_reason: None,
            created_at: Utc::now(),
            processed_at: None,
        };
        self.withdrawals.write().push(req.clone());
        self.push_ledger(
            &format!("withdraw:{}", req.id),
            tg_user_id,
            "withdraw_request",
            BalanceKind::Earning,
            -amount_cents,
            &format!("withdrawal #{} to {} {}", req.id, chain, address),
        );
        Ok(req)
    }

    async fn list_withdrawals(&self, status: Option<&str>, tg_user_id: Option<i64>, limit: usize) -> Result<Vec<WithdrawalRequest>> {
        let mut out: Vec<WithdrawalRequest> = self
            .withdrawals
            .read()
            .iter()
            .filter(|w| status.map(|s| w.status == s).unwrap_or(true))
            .filter(|w| tg_user_id.map(|u| w.tg_user_id == u).unwrap_or(true))
            .cloned()
            .collect();
        out.sort_by(|a, b| (a.status != "pending").cmp(&(b.status != "pending")).then(b.created_at.cmp(&a.created_at)));
        out.truncate(limit);
        Ok(out)
    }

    async fn complete_withdrawal(&self, id: i64, payout_tx_hash: &str) -> Result<WithdrawalRequest> {
        let _guard = self.money_lock.lock();
        let mut list = self.withdrawals.write();
        let Some(w) = list.iter_mut().find(|w| w.id == id && w.status == "pending") else {
            return Err(SousouError::NotFound(format!("pending withdrawal #{id}")));
        };
        w.status = "paid".into();
        w.payout_tx_hash = Some(payout_tx_hash.to_string());
        w.processed_at = Some(Utc::now());
        Ok(w.clone())
    }

    async fn reject_withdrawal(&self, id: i64, reason: &str) -> Result<WithdrawalRequest> {
        let _guard = self.money_lock.lock();
        let req = {
            let mut list = self.withdrawals.write();
            let Some(w) = list.iter_mut().find(|w| w.id == id && w.status == "pending") else {
                return Err(SousouError::NotFound(format!("pending withdrawal #{id}")));
            };
            w.status = "rejected".into();
            w.reject_reason = Some(reason.to_string());
            w.processed_at = Some(Utc::now());
            w.clone()
        };
        self.wallet_mut(req.tg_user_id).earning_balance_cents += req.amount_cents;
        self.push_ledger(
            &format!("withdraw_refund:{id}"),
            req.tg_user_id,
            "withdraw_refund",
            BalanceKind::Earning,
            req.amount_cents,
            &format!("withdrawal #{id} rejected: {reason}"),
        );
        Ok(req)
    }

    async fn create_report(&self, reporter_uid: Option<i64>, target: &str, reason: &str) -> Result<i64> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.reports.write().push(ContentReport {
            id,
            reporter_uid,
            target: target.to_string(),
            reason: reason.to_string(),
            status: "open".into(),
            resolution: None,
            created_at: Utc::now(),
            resolved_at: None,
        });
        Ok(id)
    }

    async fn list_reports(&self, status: Option<&str>, limit: usize) -> Result<Vec<ContentReport>> {
        Ok(self
            .reports
            .read()
            .iter()
            .rev()
            .filter(|r| status.map(|s| r.status == s).unwrap_or(true))
            .take(limit)
            .cloned()
            .collect())
    }

    async fn get_report(&self, id: i64) -> Result<Option<ContentReport>> {
        Ok(self.reports.read().iter().find(|r| r.id == id).cloned())
    }

    async fn resolve_report(&self, id: i64, status: &str, resolution: &str) -> Result<Option<ContentReport>> {
        let mut list = self.reports.write();
        let Some(r) = list.iter_mut().find(|r| r.id == id) else {
            return Ok(None);
        };
        r.status = status.to_string();
        r.resolution = Some(resolution.to_string());
        r.resolved_at = Some(Utc::now());
        Ok(Some(r.clone()))
    }

    async fn remove_blacklist_rule(&self, id: i64) -> Result<bool> {
        let removed = {
            let mut rules = self.blacklist.write();
            let Some(pos) = rules.iter().position(|r| r.0 == id) else {
                return Ok(false);
            };
            rules.remove(pos)
        };
        let (_, rule_type, pattern, _) = removed;
        let uname = pattern.trim_start_matches('@').to_ascii_lowercase();
        for mut p in self.peers.iter_mut() {
            let hit = match rule_type.as_str() {
                "peer_id" => p.id.to_string() == pattern,
                "username" => p.username.as_deref().map(|u| u.to_ascii_lowercase()) == Some(uname.clone()),
                _ => false,
            };
            if hit && p.status == "blacklisted" {
                p.status = "active".into();
            }
        }
        Ok(true)
    }

    async fn set_peer_status(&self, peer_id: i64, status: &str) -> Result<bool> {
        let Some(mut p) = self.peers.get_mut(&peer_id) else {
            return Ok(false);
        };
        p.status = status.to_string();
        Ok(true)
    }

    async fn set_peer_nsfw(&self, peer_id: i64, is_nsfw: bool) -> Result<bool> {
        let Some(mut p) = self.peers.get_mut(&peer_id) else {
            return Ok(false);
        };
        p.is_nsfw = is_nsfw;
        Ok(true)
    }

    async fn find_peer_by_username(&self, username: &str) -> Result<Option<TgPeer>> {
        let uname = username.trim_start_matches('@').to_ascii_lowercase();
        Ok(self
            .peers
            .iter()
            .find(|p| p.username.as_deref().map(|u| u.to_ascii_lowercase()) == Some(uname.clone()))
            .map(|p| p.clone()))
    }

    async fn peer_content_stats(&self) -> Result<HashMap<i64, ContentStats>> {
        let mut out: HashMap<i64, (ContentStats, f64, f64)> = HashMap::new();
        for e in self.docs.iter() {
            let d = e.value();
            let (s, views, mature_views) = out.entry(d.peer_id).or_insert_with(|| (ContentStats::default(), 0.0, 0.0));
            s.impressions += d.impressions;
            s.clicks += d.clicks;
            if matches!(d.doc_kind, DocKind::Channel | DocKind::Group) {
                continue;
            }
            s.posts += 1;
            if d.body.chars().count() >= 30 || matches!(d.doc_kind, DocKind::Video | DocKind::Photo | DocKind::File | DocKind::Audio | DocKind::Article) {
                s.substantive += 1;
            }
            s.last_post = s.last_post.max(Some(d.published_at));
            *views += d.views.max(0) as f64;
            if d.indexed_at - d.published_at >= chrono::Duration::hours(24) {
                s.mature_posts += 1;
                *mature_views += d.views.max(0) as f64;
            }
        }
        Ok(out
            .into_iter()
            .map(|(id, (mut s, views, mature_views))| {
                s.avg_post_views = views / s.posts.max(1) as f64;
                s.mature_avg_views = mature_views / s.mature_posts.max(1) as f64;
                (id, s)
            })
            .collect())
    }

    async fn update_peer_quality(&self, updates: &[(i64, f64)]) -> Result<()> {
        for (id, q) in updates {
            if let Some(mut p) = self.peers.get_mut(id) {
                p.quality_score = *q;
            }
        }
        Ok(())
    }

    async fn list_documents_by_simhash(&self, simhash: u64) -> Result<Vec<IndexedDocument>> {
        Ok(self
            .docs
            .iter()
            .filter(|e| e.simhash == simhash && !matches!(e.doc_kind, DocKind::Channel | DocKind::Group))
            .map(|e| e.value().clone())
            .collect())
    }

    async fn cross_posted_simhashes(&self, min_peers: usize) -> Result<Vec<u64>> {
        let mut peers: HashMap<u64, std::collections::HashSet<i64>> = HashMap::new();
        for e in self.docs.iter() {
            if e.simhash != 0 && !matches!(e.doc_kind, DocKind::Channel | DocKind::Group) {
                peers.entry(e.simhash).or_default().insert(e.peer_id);
            }
        }
        Ok(peers.into_iter().filter(|(_, p)| p.len() >= min_peers).map(|(h, _)| h).collect())
    }

    async fn find_peers_by_title(&self, title: &str) -> Result<Vec<TgPeer>> {
        Ok(self.peers.iter().filter(|p| p.title == title).take(20).map(|p| p.clone()).collect())
    }

    async fn record_peer_review(&self, r: &PeerReview) -> Result<()> {
        let mut r = r.clone();
        r.reviewed_at = Utc::now();
        self.peer_reviews.insert(r.peer_id, r);
        Ok(())
    }

    async fn get_peer_review(&self, peer_id: i64) -> Result<Option<PeerReview>> {
        Ok(self.peer_reviews.get(&peer_id).map(|r| r.clone()))
    }

    async fn list_peer_document_ids(&self, peer_id: i64) -> Result<Vec<String>> {
        Ok(self
            .docs
            .iter()
            .filter(|d| d.peer_id == peer_id)
            .map(|d| d.doc_id.clone())
            .collect())
    }

    async fn delete_documents(&self, doc_ids: &[String]) -> Result<usize> {
        Ok(doc_ids.iter().filter(|id| self.docs.remove(*id).is_some()).count())
    }

    async fn search_peers_admin(
        &self,
        query: Option<&str>,
        status: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<PeerAdminView>> {
        let q = query
            .map(|q| q.trim().trim_start_matches('@').to_lowercase())
            .filter(|q| !q.is_empty());
        let mut peers: Vec<TgPeer> = self
            .peers
            .iter()
            .filter(|p| status.map(|s| p.status == s).unwrap_or(true))
            .filter(|p| match &q {
                None => true,
                Some(q) => {
                    p.title.to_lowercase().contains(q.as_str())
                        || p.username.as_deref().map(|u| u.to_lowercase().contains(q.as_str())).unwrap_or(false)
                        || p.id.to_string() == *q
                }
            })
            .map(|p| p.clone())
            .collect();
        peers.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(peers
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|peer| {
                let doc_count = self.docs.iter().filter(|d| d.peer_id == peer.id).count() as i64;
                let review = self.peer_reviews.get(&peer.id).map(|r| r.clone());
                PeerAdminView { peer, doc_count, review }
            })
            .collect())
    }

    async fn get_setting(&self, key: &str) -> Result<Option<serde_json::Value>> {
        Ok(self.settings.get(key).map(|v| v.clone()))
    }

    async fn put_setting(&self, key: &str, value: &serde_json::Value) -> Result<()> {
        self.settings.insert(key.to_string(), value.clone());
        Ok(())
    }

    async fn append_audit_log(&self, action: &str, target: &str, detail: &serde_json::Value) -> Result<()> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.audit.write().push(AdminAuditEntry {
            id,
            action: action.to_string(),
            target: target.to_string(),
            detail: detail.clone(),
            created_at: Utc::now(),
        });
        Ok(())
    }

    async fn list_audit_log(&self, limit: usize) -> Result<Vec<AdminAuditEntry>> {
        Ok(self.audit.read().iter().rev().take(limit).cloned().collect())
    }

    async fn query_analytics(&self, days: u32, top_n: usize) -> Result<QueryAnalytics> {
        let days = days.clamp(1, 90);
        let since = Utc::now() - Duration::days(days as i64);
        let logs: Vec<MemSearchLog> = self.search_logs.read().iter().filter(|l| l.at >= since).cloned().collect();
        let total = logs.len() as i64;
        let users: HashSet<i64> = logs.iter().filter_map(|l| l.tg_user_id).collect();
        let zero = logs.iter().filter(|l| l.result_count == 0).count() as i64;

        let mut daily: std::collections::BTreeMap<String, (i64, HashSet<i64>, i64)> = Default::default();
        let mut per_query: HashMap<String, (i64, i64)> = HashMap::new();
        let mut per_zero: HashMap<String, i64> = HashMap::new();
        let mut per_bot: HashMap<String, i64> = HashMap::new();
        for l in &logs {
            let d = daily.entry(l.at.format("%Y-%m-%d").to_string()).or_default();
            d.0 += 1;
            if let Some(u) = l.tg_user_id {
                d.1.insert(u);
            }
            let q = l.query.trim().to_lowercase();
            if !q.is_empty() {
                let e = per_query.entry(q.clone()).or_default();
                e.0 += 1;
                e.1 += l.result_count as i64;
                if l.result_count == 0 {
                    d.2 += 1;
                    *per_zero.entry(q).or_default() += 1;
                }
            } else if l.result_count == 0 {
                d.2 += 1;
            }
            *per_bot.entry(l.bot_username.clone()).or_default() += 1;
        }
        let rank = |m: Vec<QueryStat>| {
            let mut m = m;
            m.sort_by(|a, b| b.count.cmp(&a.count).then(a.query.cmp(&b.query)));
            m.truncate(top_n);
            m
        };
        let top_queries = rank(
            per_query
                .iter()
                .map(|(q, (c, r))| QueryStat { query: q.clone(), count: *c, avg_results: *r as f64 / *c as f64 })
                .collect(),
        );
        let zero_result_queries = rank(
            per_zero
                .into_iter()
                .map(|(q, c)| QueryStat { query: q, count: c, avg_results: 0.0 })
                .collect(),
        );
        let mut by_bot: Vec<(String, i64)> = per_bot.into_iter().collect();
        by_bot.sort_by(|a, b| b.1.cmp(&a.1));

        Ok(QueryAnalytics {
            days,
            total_queries: total,
            unique_users: users.len() as i64,
            avg_latency_ms: if total > 0 { logs.iter().map(|l| l.latency_ms as f64).sum::<f64>() / total as f64 } else { 0.0 },
            zero_result_rate: if total > 0 { zero as f64 / total as f64 } else { 0.0 },
            daily: daily
                .into_iter()
                .map(|(day, (q, u, z))| DailyQueryStat { day, queries: q, users: u.len() as i64, zero_result: z })
                .collect(),
            top_queries,
            zero_result_queries,
            by_bot,
        })
    }
}
