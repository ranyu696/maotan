use crate::error::Result;
use crate::models::*;
use async_trait::async_trait;
use std::collections::HashMap;

/// Raw candidate recalled by Tantivy (lexical) or Qdrant (semantic vector).
#[derive(Debug, Clone)]
pub struct RecalledCandidate {
    pub document: IndexedDocument,
    pub lexical_rank: Option<usize>,
    pub lexical_score: f64,
    pub vector_rank: Option<usize>,
    pub vector_score: f64,
}

#[async_trait]
pub trait Embedder: Send + Sync {
    fn dimension(&self) -> usize;
    async fn embed_query(&self, text: &str) -> Result<Vec<f32>>;
    async fn embed_passages(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
}

#[async_trait]
pub trait CandidateSource: Send + Sync {
    fn source_name(&self) -> &'static str;
    async fn retrieve(
        &self,
        query: &HydratedQuery,
        request: &SearchRequest,
        limit: usize,
    ) -> Result<Vec<RecalledCandidate>>;
}

#[async_trait]
pub trait StorageRepository: Send + Sync {
    // --- Peers & Graph ---
    async fn upsert_peer(&self, peer: &TgPeer) -> Result<()>;
    async fn get_peer(&self, peer_id: i64) -> Result<Option<TgPeer>>;
    async fn get_peers_batch(&self, peer_ids: &[i64]) -> Result<HashMap<i64, TgPeer>>;
    /// Every live peer: `active` ones and those `pending` a human review (retired and
    /// taken-down peers are left out).
    async fn list_all_peers(&self) -> Result<Vec<TgPeer>>;
    async fn update_peer_scores(
        &self,
        updates: &[(i64, f64, bool)], // (peer_id, tgcred_score, impersonation_risk)
    ) -> Result<()>;
    async fn record_graph_edge(&self, edge: &GraphEdge) -> Result<()>;
    async fn list_graph_edges(&self) -> Result<Vec<GraphEdge>>;

    // --- Documents & Preview ---
    async fn upsert_document(&self, doc: &IndexedDocument) -> Result<()>;
    async fn get_document(&self, doc_id: &str) -> Result<Option<IndexedDocument>>;
    async fn list_peer_top_documents(&self, peer_id: i64, limit: usize) -> Result<Vec<IndexedDocument>>;
    async fn record_click(&self, doc_id: &str, tg_user_id: Option<i64>, kind: DocKind) -> Result<()>;
    async fn record_impressions(&self, doc_ids: &[String]) -> Result<()>;
    async fn get_user_category_affinity(&self, tg_user_id: i64) -> Result<HashMap<DocKind, f64>>;
    /// Counts one sign of a user's taste: an adult search or adult click (`adult`), or a
    /// click on something non-adult. Old signals fade (totals are halved past 200).
    async fn record_adult_signal(&self, tg_user_id: i64, adult: bool, weight: u32) -> Result<()>;
    /// Share of the user's signals that were adult, smoothed: 0.5 with no history.
    async fn get_adult_affinity(&self, tg_user_id: i64) -> Result<f64>;

    // --- Crawl Queue & Account Pool ---
    async fn enqueue_crawl_task(&self, task: CrawlTask) -> Result<bool>;
    /// Takes the highest-priority queued task and marks it `processing`.
    async fn pop_crawl_task(&self) -> Result<Option<CrawlTask>>;
    /// Records how a crawl ended: `indexed`, `failed` (retried later) or `rejected`
    /// (not indexable, e.g. a bot; never retried). Creates the row for crawls that did
    /// not come through the queue (admin "crawl now").
    async fn finish_crawl_task(&self, task: &CrawlTask, state: &str, reason: Option<&str>) -> Result<()>;
    /// Puts public-handle crawls back in the queue once their last run is older than
    /// `older_than_hours` (refresh new posts; retry failures). Returns how many were requeued.
    async fn requeue_stale_crawls(&self, older_than_hours: i64, limit: usize) -> Result<usize>;
    async fn list_submissions(&self, limit: usize) -> Result<Vec<(i64, CrawlTask, String)>>;
    async fn list_crawler_accounts(&self) -> Result<Vec<CrawlerAccount>>;
    async fn upsert_crawler_account(&self, account: &CrawlerAccount) -> Result<()>;
    async fn find_stale_resident_peers(&self, inactive_days: i64) -> Result<Vec<TgPeer>>;

    // --- Blacklist & Safety ---
    async fn is_peer_blacklisted(&self, peer_id: i64, username: Option<&str>) -> Result<bool>;
    /// Which of these peers a blacklist rule covers, in one round trip (search checks every
    /// candidate's peer; one query per candidate cost up to a second per search).
    async fn blacklisted_peers(&self, peers: &[(i64, Option<String>)]) -> Result<std::collections::HashSet<i64>> {
        let mut out = std::collections::HashSet::new();
        for (id, uname) in peers {
            if self.is_peer_blacklisted(*id, uname.as_deref()).await? {
                out.insert(*id);
            }
        }
        Ok(out)
    }
    async fn add_blacklist_rule(&self, rule_type: &str, pattern: &str, reason: &str) -> Result<()>;
    async fn list_blacklist_rules(&self) -> Result<Vec<(i64, String, String, String)>>;

    // --- Group Settings & Viral Flywheel ---
    async fn upsert_group_settings(&self, settings: &GroupSettings) -> Result<()>;
    async fn get_group_settings(&self, chat_id: i64) -> Result<Option<GroupSettings>>;
    async fn record_group_search_uv(
        &self,
        group_id: i64,
        searcher_uid: i64,
        reward_cents: i64,
    ) -> Result<bool>;

    // --- Commercial Ads & Unified Wallets ---
    async fn list_active_ads(&self, include_nsfw: bool) -> Result<Vec<AdCampaign>>;
    async fn create_ad_campaign(&self, ad: AdCampaign) -> Result<i64>;
    /// Bills one impression at the campaign's CPM bid with millicent precision
    /// (`bid_cpm_cents` per 1000 impressions == `bid_cpm_cents` millicents each).
    /// Wallet-billed campaigns debit the owner's ad balance atomically; the daily
    /// spend counter rolls over at UTC midnight. Campaigns whose owner cannot pay
    /// stop being returned by `list_active_ads`.
    async fn charge_ad_impression(&self, campaign_id: i64) -> Result<()>;
    async fn record_ad_click(&self, campaign_id: i64) -> Result<Option<String>>;
    async fn get_wallet(&self, tg_user_id: i64) -> Result<WalletAccount>;
    async fn credit_ad_wallet(&self, tg_user_id: i64, cents: i64, tx_id: &str, memo: &str) -> Result<WalletAccount>;
    async fn swap_earning_to_ad_balance(&self, tg_user_id: i64, cents: i64) -> Result<WalletAccount>;

    // --- Admin console: ad review ---
    async fn list_ads_admin(&self, audit_status: Option<&str>, limit: usize) -> Result<Vec<AdCampaign>>;
    async fn get_ad_campaign(&self, id: i64) -> Result<Option<AdCampaign>>;
    async fn review_ad_campaign(&self, id: i64, approve: bool, note: &str) -> Result<Option<AdCampaign>>;
    async fn set_ad_active(&self, id: i64, active: bool) -> Result<Option<AdCampaign>>;

    // --- Admin console: ledger ---
    /// Signed manual adjustment of one wallet bucket. Idempotent on `tx_id`; refuses to
    /// take a bucket below zero.
    async fn adjust_wallet(
        &self,
        tg_user_id: i64,
        balance: BalanceKind,
        delta_cents: i64,
        tx_id: &str,
        memo: &str,
    ) -> Result<WalletAccount>;
    async fn list_wallets(&self, limit: usize) -> Result<Vec<WalletAccount>>;
    async fn list_wallet_transactions(&self, tg_user_id: Option<i64>, limit: usize) -> Result<Vec<WalletTransaction>>;
    async fn finance_summary(&self) -> Result<FinanceSummary>;

    // --- Withdrawals (group-owner earnings payout) ---
    /// Atomically moves `amount_cents` out of the earning balance into a pending request.
    async fn create_withdrawal(
        &self,
        tg_user_id: i64,
        amount_cents: i64,
        chain: &str,
        address: &str,
    ) -> Result<WithdrawalRequest>;
    async fn list_withdrawals(&self, status: Option<&str>, tg_user_id: Option<i64>, limit: usize) -> Result<Vec<WithdrawalRequest>>;
    /// pending -> paid. Errors with `NotFound` when the request is missing or not pending.
    async fn complete_withdrawal(&self, id: i64, payout_tx_hash: &str) -> Result<WithdrawalRequest>;
    /// pending -> rejected, refunding the frozen amount to the earning balance.
    async fn reject_withdrawal(&self, id: i64, reason: &str) -> Result<WithdrawalRequest>;

    // --- Moderation: reports, takedown, peers ---
    async fn create_report(&self, reporter_uid: Option<i64>, target: &str, reason: &str) -> Result<i64>;
    async fn list_reports(&self, status: Option<&str>, limit: usize) -> Result<Vec<ContentReport>>;
    async fn get_report(&self, id: i64) -> Result<Option<ContentReport>>;
    async fn resolve_report(&self, id: i64, status: &str, resolution: &str) -> Result<Option<ContentReport>>;
    async fn remove_blacklist_rule(&self, id: i64) -> Result<bool>;
    async fn set_peer_status(&self, peer_id: i64, status: &str) -> Result<bool>;
    async fn set_peer_nsfw(&self, peer_id: i64, is_nsfw: bool) -> Result<bool>;
    async fn find_peer_by_username(&self, username: &str) -> Result<Option<TgPeer>>;
    /// Per-peer post statistics (cards excluded) for the content-quality score.
    async fn peer_content_stats(&self) -> Result<HashMap<i64, ContentStats>>;
    /// Stores recomputed content-quality scores; leaves `updated_at` alone (derived data).
    async fn update_peer_quality(&self, updates: &[(i64, f64)]) -> Result<()>;
    /// Posts (not channel/group cards) carrying exactly this text fingerprint, any peer.
    async fn list_documents_by_simhash(&self, simhash: u64) -> Result<Vec<IndexedDocument>>;
    /// Fingerprints of posts found in at least `min_peers` distinct peers (cross-posted text).
    async fn cross_posted_simhashes(&self, min_peers: usize) -> Result<Vec<u64>>;
    /// Peers with exactly this title (at most 20), for spotting one chat under several usernames.
    async fn find_peers_by_title(&self, title: &str) -> Result<Vec<TgPeer>>;
    async fn record_peer_review(&self, review: &PeerReview) -> Result<()>;
    async fn get_peer_review(&self, peer_id: i64) -> Result<Option<PeerReview>>;
    async fn list_peer_document_ids(&self, peer_id: i64) -> Result<Vec<String>>;
    async fn delete_documents(&self, doc_ids: &[String]) -> Result<usize>;
    async fn search_peers_admin(
        &self,
        query: Option<&str>,
        status: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<PeerAdminView>>;

    // --- Settings, audit trail, analytics ---
    async fn get_setting(&self, key: &str) -> Result<Option<serde_json::Value>>;
    async fn put_setting(&self, key: &str, value: &serde_json::Value) -> Result<()>;
    async fn append_audit_log(&self, action: &str, target: &str, detail: &serde_json::Value) -> Result<()>;
    async fn list_audit_log(&self, limit: usize) -> Result<Vec<AdminAuditEntry>>;
    async fn query_analytics(&self, days: u32, top_n: usize) -> Result<QueryAnalytics>;

    // --- Telemetry ---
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
    ) -> Result<()>;
    async fn get_user_recent_queries(&self, tg_user_id: i64, limit: usize) -> Result<Vec<String>>;
    /// Short-lived token -> query text map backing bot pagination buttons and deep links
    /// (callback_data and start parameters are capped at 64 bytes).
    async fn put_query_token(&self, token: &str, query: &str) -> Result<()>;
    async fn get_query_token(&self, token: &str) -> Result<Option<String>>;
    async fn get_metrics(&self) -> Result<SystemMetrics>;
}
