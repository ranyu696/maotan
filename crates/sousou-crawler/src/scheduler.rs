use crate::ai_review::AiReviewer;
use crate::article::ArticleExtractor;
use crate::curation::{self, LanguageScope, PeerSample, Verdict};
use crate::discovery::SnowballTarget;
use crate::mtproto_pool::MtprotoAccountPool;
use crate::web_mirror::{deterministic_peer_id, AccountKind, WebMirrorScraper};
use sousou_core::*;
use sousou_index::SearchEngine;
use std::sync::Arc;
use tokio::sync::watch;
use tokio::time::{sleep, Duration};
use tracing::{debug, info, warn};

/// Orchestrates the 3-Channel Anti-Ban Crawler:
/// - Public `@username` -> Channel 1 (`t.me/s/` zero-account web mirror) + Channel 2 (`getChannelRecommendations` fission)
/// - Private `+invite` -> Channel 3 (`<450` watermark resident userbot pool + dead group eviction)
/// - `telegra.ph` -> ArticleExtractor
fn env_i32(key: &str, default: i32) -> i32 {
    std::env::var(key).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

/// Sources that mean a person asked for this target (not automatic discovery).
fn is_explicit_source(source: &str) -> bool {
    matches!(source, "admin" | "user_submit")
}

/// Channels smaller than this are not worth a similar-channel lookup.
const SIMILAR_MIN_MEMBERS: i32 = 300;

enum CrawlOutcome {
    Indexed(usize),
    /// Permanently not indexable (bot, personal account, blacklisted, ...).
    Rejected(String),
}

pub struct ThreeChannelCrawler {
    pub engine: Arc<SearchEngine>,
    pub web_mirror: Arc<WebMirrorScraper>,
    pub articles: Arc<ArticleExtractor>,
    pub mtproto_pool: Arc<MtprotoAccountPool>,
    enable_similar_fission: bool,
    join_private_invites: bool,
    dead_group_days: i64,
    refresh_hours: i64,
    language_scope: LanguageScope,
    reviewer: Option<Arc<AiReviewer>>,
    /// Automatically discovered peers below this many members are not indexed.
    min_members_index: i32,
    /// Links are only followed from peers with at least this many members (admin seeds
    /// excepted), which starves networks of tiny spam groups that link to each other.
    min_members_expand: i32,
}

/// Counts from a curation pass over already-indexed peers.
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct RereviewSummary {
    pub checked: usize,
    pub accepted: usize,
    pub rejected: usize,
    pub held_for_review: usize,
    pub skipped_admin_decided: usize,
    /// Extra usernames of one chat folded into its main entry.
    pub duplicates_merged: usize,
    /// Peers newly labelled adult (hidden from the iOS-safe bot).
    pub marked_adult: usize,
    /// Stored posts removed by the safety sweep (their channels are held or taken down).
    pub unsafe_posts_removed: usize,
    /// Stored lure ads / noise posts removed by the sweep (their channels are untouched).
    pub ad_posts_removed: usize,
}

/// Outcome of looking for the same chat under other public usernames.
enum Twins {
    None,
    /// Another handle is the main entry; this one is an alias of it.
    KeepOther(String),
    /// This handle is the main entry; these peer ids were retired as its aliases.
    KeepThis(Vec<i64>),
}

impl ThreeChannelCrawler {
    pub async fn new(config: &AppConfig, engine: Arc<SearchEngine>) -> Arc<Self> {
        let mtproto_pool = MtprotoAccountPool::initialize(config, engine.storage.clone()).await;
        Arc::new(Self {
            engine,
            web_mirror: Arc::new(WebMirrorScraper::new(config.crawler_max_history_messages)),
            articles: Arc::new(ArticleExtractor::new()),
            mtproto_pool,
            enable_similar_fission: config.crawler_enable_similar_channels,
            join_private_invites: config.crawler_join_private_invites,
            dead_group_days: config.crawler_dead_group_days,
            refresh_hours: config.crawler_refresh_hours,
            language_scope: LanguageScope::from_env_value(
                &std::env::var("CRAWLER_LANGUAGES").unwrap_or_else(|_| "zh".into()),
            ),
            min_members_index: env_i32("CRAWLER_MIN_MEMBERS", 100),
            min_members_expand: env_i32("CRAWLER_EXPAND_MIN_MEMBERS", 500),
            reviewer: AiReviewer::from_env().map(|r| {
                info!("AI curation enabled (model {})", r.model());
                Arc::new(r)
            }),
        })
    }

    /// Crawls one target right away (admin "crawl now") with the same bookkeeping as
    /// the background workers. Returns the number of items indexed.
    pub async fn process_target(&self, raw_target: &str) -> Result<usize> {
        let Some(parsed) = SnowballTarget::parse_single(raw_target) else {
            return Err(SousouError::Crawler(format!(
                "invalid Telegram/Telegraph target: {raw_target}"
            )));
        };
        self.crawl(&parsed.to_crawl_task("admin", 95, None)).await
    }

    /// Runs a task and records its outcome in the crawl queue.
    pub async fn crawl(&self, task: &CrawlTask) -> Result<usize> {
        let result = self.process(&task.target, &task.source).await;
        let (state, reason) = match &result {
            Ok(CrawlOutcome::Indexed(_)) => ("indexed", None),
            Ok(CrawlOutcome::Rejected(why)) => ("rejected", Some(why.clone())),
            Err(e) => ("failed", Some(e.to_string())),
        };
        if let Err(e) = self.engine.storage.finish_crawl_task(task, state, reason.as_deref()).await {
            warn!("could not record crawl outcome for {}: {e}", task.target);
        }
        match result {
            Ok(CrawlOutcome::Indexed(n)) => Ok(n),
            Ok(CrawlOutcome::Rejected(why)) => Err(SousouError::Crawler(format!("not indexable: {why}"))),
            Err(e) => Err(e),
        }
    }

    async fn process(&self, raw_target: &str, source: &str) -> Result<CrawlOutcome> {
        let explicit = is_explicit_source(source);
        let Some(parsed) = SnowballTarget::parse_single(raw_target) else {
            return Err(SousouError::Crawler(format!(
                "invalid Telegram/Telegraph target: {raw_target}"
            )));
        };

        match parsed {
            SnowballTarget::PublicUsername(uname) => {
                let peer_id = deterministic_peer_id(&uname);
                let existing = self.engine.storage.get_peer(peer_id).await.ok().flatten();
                // Taken-down peers stay down: never re-ingest them through discovery.
                if existing.as_ref().is_some_and(|p| p.status == "blacklisted")
                    || self
                        .engine
                        .storage
                        .is_peer_blacklisted(peer_id, Some(&uname))
                        .await
                        .unwrap_or(false)
                {
                    return Ok(CrawlOutcome::Rejected("blacklisted".into()));
                }
                // Refresh crawls only page back to the newest message already indexed.
                let stop_at = existing.as_ref().map(|p| p.last_crawled_msg_id as i64).unwrap_or(0);

                // Channel 1: Stateless t.me/s/ web mirror scrape (0 account cost!). The first
                // page decides; history is fetched only for chats that pass every gate.
                let output = self.web_mirror.crawl_first_page(&uname).await?;
                if !output.kind.is_indexable() {
                    // Bots and personal accounts are dead ends, not searchable content.
                    if existing.is_some() {
                        self.engine.retire_peer(peer_id).await?;
                    }
                    return Ok(CrawlOutcome::Rejected(output.kind.label().into()));
                }
                // A secondary username of a channel we index under its primary handle.
                if let Some(primary) = output.primary_username.clone() {
                    if existing.is_some() {
                        self.engine.retire_peer(peer_id).await?;
                    }
                    let _ = self
                        .engine
                        .storage
                        .enqueue_crawl_task(SnowballTarget::PublicUsername(primary.clone()).to_crawl_task("alias", 45, None))
                        .await;
                    return Ok(CrawlOutcome::Rejected(format!("alias_of:@{primary}")));
                }
                // A group (or post-less channel) shows no alias hint, so the same chat under
                // another username is spotted by its card instead.
                if let Twins::KeepOther(keep) = self.resolve_twins(&output.peer).await? {
                    self.mark_duplicate(peer_id, existing.is_some(), &keep).await?;
                    return Ok(CrawlOutcome::Rejected(format!("alias_of:@{keep}")));
                }

                let kind = output.kind;
                let member_count = output.peer.member_count;
                let src_peer_id = output.peer.id;
                // Size gate before any (paid) review: automatic discovery skips tiny peers.
                if !explicit && member_count < self.min_members_index {
                    let verdict = Verdict::Reject(
                        curation::RejectReason::TooSmall,
                        format!("{member_count} members (< {})", self.min_members_index),
                    );
                    self.apply_verdict(peer_id, existing.is_some(), &verdict, "rules").await?;
                    return Ok(CrawlOutcome::Rejected("too_small".into()));
                }
                let sample = PeerSample {
                    username: uname.clone(),
                    title: output.peer.title.clone(),
                    about: output.peer.about.clone(),
                    member_count,
                    is_group: kind == AccountKind::Group,
                    messages: output
                        .documents
                        .iter()
                        .rev()
                        .filter(|d| !d.body.trim().is_empty())
                        .take(curation::SAMPLE_MESSAGES)
                        .map(|d| d.body.clone())
                        .collect(),
                };
                let (verdict, source, ai_adult) = self.curate(peer_id, &sample, false).await;
                if let Verdict::Reject(reason, _) = &verdict {
                    self.apply_verdict(peer_id, existing.is_some(), &verdict, source).await?;
                    return Ok(CrawlOutcome::Rejected(reason.code().into()));
                }
                let held = matches!(verdict, Verdict::Review(_));
                let output = self.web_mirror.crawl_history(&uname, output, stop_at).await;

                let mut peer = output.peer;
                peer.is_nsfw |= ai_adult;
                if held && existing.is_none() {
                    peer.status = "pending".into();
                }
                self.engine.ingest_peer(peer).await?;
                self.apply_verdict(peer_id, true, &verdict, source).await?;

                // Cross-promotion hubs mix casino / laundering ads into normal posts.
                let docs: Vec<IndexedDocument> = output
                    .documents
                    .into_iter()
                    .filter(|doc| !curation::is_harmful_ad(&format!("{} {}", doc.title, doc.body)))
                    .collect();
                let count = 1 + self.engine.ingest_documents(docs).await;
                if held {
                    // Not expanded until a human approves it.
                    return Ok(CrawlOutcome::Indexed(count));
                }
                if source != "admin" && member_count < self.min_members_expand {
                    // Indexed, but too small to vouch for the places it links to.
                    return Ok(CrawlOutcome::Indexed(count));
                }

                // Record forward graph edges for TGCred PageRank!
                for fwd_uname in output.forward_usernames {
                    let dst_id = deterministic_peer_id(&fwd_uname);
                    let _ = self
                        .engine
                        .storage
                        .record_graph_edge(&GraphEdge {
                            src_peer_id,
                            dst_peer_id: dst_id,
                            edge_kind: EdgeKind::Forward,
                            weight: 1.0,
                        })
                        .await;
                }

                // Snowball: queue every channel / group / article this one links to.
                // Private invites need a resident MTProto account; without one they would
                // only pile up as failures, and refresh crawls rediscover them later anyway.
                let can_join_private = self.join_private_invites && self.mtproto_pool.active_count() > 0;
                for sb in output.snowball_targets {
                    if matches!(sb, SnowballTarget::PrivateInviteHash(_)) && !can_join_private {
                        continue;
                    }
                    if let SnowballTarget::PublicUsername(dst) = &sb {
                        let _ = self
                            .engine
                            .storage
                            .record_graph_edge(&GraphEdge {
                                src_peer_id,
                                dst_peer_id: deterministic_peer_id(dst),
                                edge_kind: EdgeKind::Link,
                                weight: 0.5,
                            })
                            .await;
                    }
                    let _ = self
                        .engine
                        .storage
                        .enqueue_crawl_task(sb.to_crawl_task("snowball_message", 40, None))
                        .await;
                }

                // Channel 2: Official Telegram Similar Channels fission if MTProto pool is loaded
                // Spent only on established channels: every lookup costs the account a
                // resolveUsername plus a recommendations call against its flood budget.
                if kind == AccountKind::Channel
                    && member_count >= SIMILAR_MIN_MEMBERS
                    && self.enable_similar_fission
                    && self.mtproto_pool.active_count() > 0
                {
                    for sim_uname in self.mtproto_pool.fetch_similar_channel_usernames(&uname).await {
                        let sim_id = deterministic_peer_id(&sim_uname);
                        let _ = self
                            .engine
                            .storage
                            .record_graph_edge(&GraphEdge {
                                src_peer_id,
                                dst_peer_id: sim_id,
                                edge_kind: EdgeKind::Recommendation,
                                weight: 0.8,
                            })
                            .await;
                        let target = SnowballTarget::PublicUsername(sim_uname);
                        let _ = self
                            .engine
                            .storage
                            .enqueue_crawl_task(target.to_crawl_task("similar_channels", 55, None))
                            .await;
                    }
                }

                Ok(CrawlOutcome::Indexed(count))
            }
            SnowballTarget::PrivateInviteHash(hash) => {
                if !self.join_private_invites {
                    return Ok(CrawlOutcome::Rejected("private_invites_disabled".into()));
                }
                if self.mtproto_pool.active_count() == 0 {
                    return Ok(CrawlOutcome::Rejected("needs_mtproto_account".into()));
                }
                // Channel 3: Gated <450 resident private group pool
                if let Some((_acc_id, peer)) = self.mtproto_pool.try_join_private_invite(&hash).await? {
                    self.engine.ingest_peer(peer).await?;
                    Ok(CrawlOutcome::Indexed(1))
                } else {
                    debug!("Skipped +{} join (no resident MTProto slot free)", hash);
                    Err(SousouError::Crawler("no resident MTProto slot free".into()))
                }
            }
            SnowballTarget::TelegraphUrl(url) => {
                let doc = self.articles.fetch_article(&url, 0, "Telegraph 专栏").await?;
                self.engine.ingest_document(doc).await?;
                Ok(CrawlOutcome::Indexed(1))
            }
        }
    }

    /// Runs the curation gates for a peer. An earlier admin decision stands (the CSAM
    /// sentinel still applies); otherwise rules run first and the AI reviewer, when
    /// configured, sees whatever the rules accept unless it already accepted this peer.
    /// Returns the verdict and who produced it ("rules", "ai" or "admin").
    /// `fresh_ai` asks the model again even when it accepted this peer before (used after
    /// the review policy changes). The flag is the model's adult-content label (false
    /// whenever the model was not asked).
    async fn curate(&self, peer_id: i64, sample: &PeerSample, fresh_ai: bool) -> (Verdict, &'static str, bool) {
        let rules = curation::rule_verdict(sample, self.language_scope);
        let prior = self.engine.storage.get_peer_review(peer_id).await.ok().flatten();
        if let Some(p) = &prior {
            if p.source == "admin" {
                return match rules {
                    Verdict::Reject(curation::RejectReason::Csam, _) => (rules, "rules", false),
                    _ if p.verdict == "accept" => (Verdict::Accept, "admin", false),
                    _ => (Verdict::Reject(curation::RejectReason::Policy, format!("admin: {}", p.note)), "admin", false),
                };
            }
        }
        if rules != Verdict::Accept {
            return (rules, "rules", false);
        }
        let Some(reviewer) = &self.reviewer else {
            return (Verdict::Accept, "rules", false);
        };
        if !fresh_ai && prior.as_ref().is_some_and(|p| p.source == "ai" && p.verdict == "accept") {
            return (Verdict::Accept, "ai", false);
        }
        // The rules above already weighed how much of the feed is casino / laundering ads
        // (and those posts are never indexed), so the model judges the channel's own
        // content: a news channel that sells ad slots to casinos is not a casino.
        let mut own = sample.clone();
        own.messages.retain(|m| !curation::is_harmful_ad(m));
        match reviewer.review(&own).await {
            Ok(r) => {
                sousou_core::heartbeat::ok("ai_review", Some(format!("@{}", sample.username)));
                (r.verdict, "ai", r.adult)
            }
            Err(e) => {
                // A reviewer outage must not stall crawling: fall back to the rules, and
                // record it as a rules decision so the AI gets another look next time.
                warn!("AI review unavailable for @{}: {e}", sample.username);
                sousou_core::heartbeat::err("ai_review", format!("@{}: {e}", sample.username));
                (Verdict::Accept, "rules", false)
            }
        }
    }

    /// Finds `candidate`'s chat already stored under other usernames and picks the entry
    /// to keep: one a human decided on or that was taken down, otherwise the best-ranked
    /// handle. When `candidate` wins, the other entries are retired here.
    async fn resolve_twins(&self, candidate: &TgPeer) -> Result<Twins> {
        let twins: Vec<TgPeer> = self
            .engine
            .storage
            .find_peers_by_title(&candidate.title)
            .await?
            .into_iter()
            .filter(|t| t.status != "dead" && curation::same_chat(t, candidate))
            .collect();
        if twins.is_empty() {
            return Ok(Twins::None);
        }
        for t in &twins {
            let admin = matches!(self.engine.storage.get_peer_review(t.id).await, Ok(Some(r)) if r.source == "admin");
            if admin || t.status == "blacklisted" {
                return Ok(Twins::KeepOther(t.username.clone().unwrap_or_default()));
            }
        }
        let best = twins.iter().min_by_key(|t| curation::username_rank(t)).expect("non-empty");
        if curation::username_rank(best) < curation::username_rank(candidate) {
            return Ok(Twins::KeepOther(best.username.clone().unwrap_or_default()));
        }
        let keep = candidate.username.clone().unwrap_or_default();
        let mut ids = Vec::with_capacity(twins.len());
        for t in &twins {
            self.mark_duplicate(t.id, true, &keep).await?;
            ids.push(t.id);
        }
        Ok(Twins::KeepThis(ids))
    }

    async fn mark_duplicate(&self, peer_id: i64, stored: bool, keep: &str) -> Result<()> {
        let verdict = Verdict::Reject(curation::RejectReason::Duplicate, format!("与 @{keep} 是同一个群/频道"));
        self.apply_verdict(peer_id, stored, &verdict, "rules").await
    }

    /// Records a verdict and enforces it on an already-stored peer.
    async fn apply_verdict(&self, peer_id: i64, stored: bool, verdict: &Verdict, src: &str) -> Result<()> {
        let (verdict_str, reason_code, note) = match verdict {
            Verdict::Accept => ("accept", String::new(), String::new()),
            Verdict::Reject(reason, note) => ("reject", reason.code().to_string(), note.clone()),
            Verdict::Review(note) => {
                // Child-safety holds are flagged so reviewers see them first.
                let code = if note.contains("minor-coded") || note.contains("涉未成年") { "csam_suspect" } else { "needs_human" };
                ("review", code.to_string(), note.clone())
            }
        };
        // Admin decisions are never overwritten by automated passes.
        if let Ok(Some(prior)) = self.engine.storage.get_peer_review(peer_id).await {
            if prior.source == "admin" && !matches!(verdict, Verdict::Reject(curation::RejectReason::Csam, _)) {
                return Ok(());
            }
        }
        self.engine
            .storage
            .record_peer_review(&PeerReview {
                peer_id,
                verdict: verdict_str.into(),
                reason_code: reason_code.clone(),
                source: src.into(),
                note: note.clone(),
                reviewed_at: chrono::Utc::now(),
            })
            .await?;
        if !stored {
            return Ok(());
        }
        match verdict {
            Verdict::Reject(reason, _) if reason.is_harmful() => {
                self.engine.takedown_peer(peer_id, &format!("auto:{}", reason.code()), true).await?;
            }
            Verdict::Reject(_, _) => {
                self.engine.retire_peer(peer_id).await?;
            }
            Verdict::Review(_) => {
                self.engine.storage.set_peer_status(peer_id, "pending").await?;
            }
            Verdict::Accept => {
                if let Ok(Some(p)) = self.engine.storage.get_peer(peer_id).await {
                    if p.status == "pending" {
                        self.engine.storage.set_peer_status(peer_id, "active").await?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Re-runs curation over every searchable or held peer, from stored data (title,
    /// description, top posts). Used after tightening the gates to clean the index.
    pub async fn rereview_all(&self, fresh_ai: bool) -> Result<RereviewSummary> {
        let mut summary = RereviewSummary::default();
        match self.engine.sweep_cross_posted_ads().await {
            Ok(n) => summary.ad_posts_removed += n,
            Err(e) => warn!("cross-posted ad sweep failed: {e}"),
        }
        let mut retired = std::collections::HashSet::new();
        for peer in self.engine.storage.list_all_peers().await? {
            if !matches!(peer.status.as_str(), "active" | "pending") || retired.contains(&peer.id) {
                continue;
            }
            summary.checked += 1;
            match self.resolve_twins(&peer).await {
                Ok(Twins::KeepOther(keep)) => {
                    summary.duplicates_merged += 1;
                    retired.insert(peer.id);
                    if let Err(e) = self.mark_duplicate(peer.id, true, &keep).await {
                        warn!("rereview of peer {} failed: {e}", peer.id);
                    }
                    continue;
                }
                Ok(Twins::KeepThis(ids)) => {
                    summary.duplicates_merged += ids.len();
                    retired.extend(ids);
                }
                Ok(Twins::None) => {}
                Err(e) => warn!("duplicate check of peer {} failed: {e}", peer.id),
            }
            // Safety first, for every live peer (admin-approved ones too): stored posts are
            // re-checked against the current rules.
            match self.engine.sweep_peer_documents(peer.id).await {
                Ok(sweep) => {
                    summary.ad_posts_removed += sweep.dropped;
                    if sweep.unsafe_removed > 0 {
                        summary.unsafe_posts_removed += sweep.unsafe_removed;
                        let now = self.engine.storage.get_peer(peer.id).await.ok().flatten().map(|p| p.status);
                        if matches!(now.as_deref(), Some("pending" | "blacklisted")) {
                            summary.held_for_review += 1;
                            continue; // held (or taken down) by the sweep; keep that decision
                        }
                    }
                }
                Err(e) => warn!("safety sweep of peer {} failed: {e}", peer.id),
            }
            // Adult label from the name/description (the editable 性相关词 list): applies to
            // every live peer, admin-approved ones included, so the iOS-safe bot hides them.
            let card = format!("{} {}", peer.title, peer.about);
            let mut is_adult = peer.is_nsfw;
            if !is_adult
                && sousou_algo::infer_nsfw_content(&card, &sousou_algo::extract_media_codes(&card))
                && self.engine.storage.set_peer_nsfw(peer.id, true).await.unwrap_or(false)
            {
                is_adult = true;
                summary.marked_adult += 1;
            }
            if let Ok(Some(prior)) = self.engine.storage.get_peer_review(peer.id).await {
                if prior.source == "admin" {
                    summary.skipped_admin_decided += 1;
                    continue;
                }
            }
            if peer.member_count < self.min_members_index
                && self.engine.storage.get_group_settings(peer.id).await.ok().flatten().is_none()
            {
                let verdict = Verdict::Reject(
                    curation::RejectReason::TooSmall,
                    format!("{} members (< {})", peer.member_count, self.min_members_index),
                );
                summary.rejected += 1;
                if let Err(e) = self.apply_verdict(peer.id, true, &verdict, "rules").await {
                    warn!("rereview of peer {} failed: {e}", peer.id);
                }
                continue;
            }
            let docs = self.engine.storage.list_peer_top_documents(peer.id, curation::SAMPLE_MESSAGES).await.unwrap_or_default();
            let sample = PeerSample {
                username: peer.username.clone().unwrap_or_default(),
                title: peer.title.clone(),
                about: peer.about.clone(),
                member_count: peer.member_count,
                is_group: peer.peer_type != "channel",
                messages: docs.into_iter().map(|d| d.body).filter(|b| !b.trim().is_empty()).collect(),
            };
            let (verdict, source, ai_adult) = self.curate(peer.id, &sample, fresh_ai).await;
            if ai_adult && !is_adult && self.engine.storage.set_peer_nsfw(peer.id, true).await.unwrap_or(false) {
                summary.marked_adult += 1;
            }
            match &verdict {
                Verdict::Accept => summary.accepted += 1,
                Verdict::Reject(..) => summary.rejected += 1,
                Verdict::Review(_) => summary.held_for_review += 1,
            }
            if let Err(e) = self.apply_verdict(peer.id, true, &verdict, source).await {
                warn!("rereview of peer {} failed: {e}", peer.id);
            }
        }
        info!("Curation pass finished: {summary:?}");
        sousou_core::heartbeat::ok(
            "rereview",
            format!("checked {}, rejected {}, held {}", summary.checked, summary.rejected, summary.held_for_review),
        );
        Ok(summary)
    }

    pub fn spawn_workers(
        self: &Arc<Self>,
        concurrency: usize,
        mut shutdown: watch::Receiver<bool>,
    ) {
        for worker_idx in 0..concurrency.max(1) {
            let crawler = self.clone();
            let mut rx = shutdown.clone();
            tokio::spawn(async move {
                info!("Started 3-channel crawler worker #{worker_idx}");
                loop {
                    tokio::select! {
                        _ = rx.changed() => break,
                        _ = sleep(Duration::from_secs(2)) => {
                            if let Ok(Some(task)) = crawler.engine.storage.pop_crawl_task().await {
                                match crawler.crawl(&task).await {
                                    Ok(n) => {
                                        info!("Crawler worker #{worker_idx} indexed {n} items from {}", task.target);
                                        sousou_core::heartbeat::ok("crawler", format!("{} ({n})", task.target));
                                    }
                                    Err(e) => {
                                        warn!("Crawler worker #{worker_idx} skipped {}: {}", task.target, e);
                                        sousou_core::heartbeat::err("crawler", format!("{}: {e}", task.target));
                                    }
                                }
                            }
                        }
                    }
                }
            });
        }

        // Refresh loop: channels are re-crawled every `refresh_hours` so new posts get
        // indexed and the link graph keeps growing; failed crawls get retried the same way.
        let refresher = self.clone();
        let mut refresh_rx = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = refresh_rx.changed() => break,
                    _ = sleep(Duration::from_secs(600)) => {
                        match refresher.engine.storage.requeue_stale_crawls(refresher.refresh_hours, 200).await {
                            Ok(n) => {
                                if n > 0 {
                                    info!("Requeued {n} channels for refresh crawling");
                                }
                                sousou_core::heartbeat::ok("refresh", format!("{n} requeued"));
                            }
                            Err(e) => {
                                warn!("refresh requeue failed: {e}");
                                sousou_core::heartbeat::err("refresh", e);
                            }
                        }
                    }
                }
            }
        });

        // Periodic dead private group eviction loop (<500 group cap guardian)
        let pool_guardian = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.changed() => break,
                    _ = sleep(Duration::from_secs(3600)) => {
                        if let Ok(evicted) = pool_guardian.mtproto_pool.evict_dead_resident_groups(pool_guardian.dead_group_days).await {
                            if evicted > 0 {
                                info!("Evicted {evicted} inactive private groups to free MTProto account slots");
                            }
                        }
                    }
                }
            }
        });
    }
}
