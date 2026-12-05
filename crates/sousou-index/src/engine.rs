use crate::embedder::MultiBackendEmbedder;
use crate::gate::{GateDecision, ValueGate};
use crate::lexical::TantivyLexicalIndex;
use crate::vector::HybridVectorStore;
use sousou_algo::{
    compute_media_fingerprint, compute_simhash, compute_tgcred_and_scam_risk, extract_media_codes,
    infer_nsfw_content, HomeMixerPipeline, SafetySentinel,
};
use sousou_core::*;
use std::sync::Arc;
use tracing::{info, warn};

/// Posts removed by the safety rules before the whole channel is hidden for review
/// (`SAFETY_HOLD_AFTER_POST_HITS`, default 10). Below it only the posts themselves go.
static HOLD_AFTER_POST_HITS: std::sync::LazyLock<u32> = std::sync::LazyLock::new(|| {
    std::env::var("SAFETY_HOLD_AFTER_POST_HITS").ok().and_then(|v| v.trim().parse().ok()).filter(|&n| n >= 1).unwrap_or(10)
});
const SAFETY_HITS_KEY: &str = "safety_post_hits";

/// Distinct channels carrying one promotional text before it counts as a placed ad.
const CROSS_POST_MIN_PEERS: usize = 3;

/// A post that could be a placed ad if copied around: a real fingerprint, some text, a
/// link or handle to another chat, and not the advertiser's own copy.
fn is_cross_post_candidate(doc: &IndexedDocument) -> bool {
    if doc.simhash == 0 || matches!(doc.doc_kind, DocKind::Channel | DocKind::Group) {
        return false;
    }
    let text = format!("{} {}", doc.title, doc.body);
    let lower = text.to_lowercase();
    lower.chars().filter(|c| c.is_alphanumeric()).count() >= 20
        && crate::gate::external_targets(&lower, doc.peer_username.as_deref()) >= 1
        && !crate::gate::mentions_self(&text, doc.peer_username.as_deref())
}

/// What [`SearchEngine::sweep_peer_documents`] removed.
#[derive(Debug, Default, Clone, Copy)]
pub struct SweepOutcome {
    /// Posts that failed the safety rules (the peer is held or taken down).
    pub unsafe_removed: usize,
    /// Posts the gate now drops: lure ads, noise (the peer is untouched).
    pub dropped: usize,
}

/// Unified Search & Ingestion Service coordinating Storage, Tantivy, Embedder, Qdrant,
/// Twitter Home-Mixer Pipeline, and TGCred Graph Authority recalculation.
pub struct SearchEngine {
    pub storage: Arc<dyn StorageRepository>,
    pub lexical: Arc<TantivyLexicalIndex>,
    pub vector: Arc<HybridVectorStore>,
    pub embedder: Arc<MultiBackendEmbedder>,
    pub pipeline: HomeMixerPipeline,
    pub weights: SharedWeights,
}

impl SearchEngine {
    pub async fn initialize(config: &AppConfig, storage: Arc<dyn StorageRepository>) -> Result<Arc<Self>> {
        let embedder = MultiBackendEmbedder::from_config(config);
        let lexical = Arc::new(TantivyLexicalIndex::open_or_in_ram(Some(
            &config.tantivy_index_dir,
        ))?);
        let vector = Arc::new(
            HybridVectorStore::connect_or_fallback(
                config.qdrant_url.as_deref(),
                &config.qdrant_collection,
                embedder.dimension(),
            )
            .await,
        );

        let sources: Vec<Arc<dyn CandidateSource>> = vec![lexical.clone(), vector.clone()];
        let pipeline = HomeMixerPipeline::new(
            storage.clone(),
            Some(embedder.clone()),
            sources,
            config.weights.clone(),
            config.uv_reward_cents_per_search,
        );

        Ok(Arc::new(Self {
            storage,
            lexical,
            vector,
            embedder,
            pipeline,
            weights: config.weights.clone(),
        }))
    }

    pub async fn new_in_memory(storage: Arc<dyn StorageRepository>) -> Result<Arc<Self>> {
        let weights = Arc::new(parking_lot::RwLock::new(RankingWeights::default()));
        let embedder = MultiBackendEmbedder::new_feature_hash(256);
        let lexical = Arc::new(TantivyLexicalIndex::open_or_in_ram(None)?);
        let vector = Arc::new(HybridVectorStore::connect_or_fallback(None, "mem", 256).await);
        let sources: Vec<Arc<dyn CandidateSource>> = vec![lexical.clone(), vector.clone()];
        let pipeline = HomeMixerPipeline::new(
            storage.clone(),
            Some(embedder.clone()),
            sources,
            weights.clone(),
            2,
        );
        Ok(Arc::new(Self {
            storage,
            lexical,
            vector,
            embedder,
            pipeline,
            weights,
        }))
    }

    /// Ingests a Telegram channel/group peer and automatically indexes its searchable Peer Card.
    pub async fn ingest_peer(&self, mut peer: TgPeer) -> Result<()> {
        if let Err(err) = SafetySentinel::check_text(&format!("{} {}", peer.title, peer.about)) {
            // The channel's own name/description is over the line: full takedown, so no
            // documents linger behind a blacklist rule.
            warn!("Blocked unsafe peer {} ({}): {}", peer.id, peer.title, err);
            let reason = format!("auto:csam {err}");
            if self.storage.get_peer(peer.id).await.ok().flatten().is_some() {
                let _ = self.takedown_peer(peer.id, &reason, true).await;
            } else {
                let _ = self.storage.add_blacklist_rule("peer_id", &peer.id.to_string(), &reason).await;
            }
            self.record_safety_review(peer.id, "reject", "csam", &err.to_string()).await;
            return Err(err);
        }

        let card_text = format!("{} {}", peer.title, peer.about);
        let codes = extract_media_codes(&card_text);
        // Sticky: the AI reviewer may have labelled it adult from posts a refresh no longer sees.
        let was_adult = self.storage.get_peer(peer.id).await.ok().flatten().is_some_and(|p| p.is_nsfw);
        peer.is_nsfw = peer.is_nsfw || was_adult || infer_nsfw_content(&card_text, &codes);
        peer.simhash = compute_simhash(&card_text);
        self.storage.upsert_peer(&peer).await?;

        let url = if let Some(uname) = &peer.username {
            format!("https://t.me/{uname}")
        } else if let Some(hash) = &peer.invite_hash {
            format!("https://t.me/+{hash}")
        } else {
            format!("https://t.me/c/{}", peer.id.abs())
        };

        let kind = if peer.peer_type == "group" || peer.peer_type == "forum" {
            DocKind::Group
        } else {
            DocKind::Channel
        };

        let peer_doc = IndexedDocument {
            doc_id: format!("peer:{}", peer.id),
            doc_kind: kind,
            peer_id: peer.id,
            peer_username: peer.username.clone(),
            peer_title: peer.title.clone(),
            message_id: None,
            url,
            title: peer.title.clone(),
            // A description stuffed with search bait would make the card match every query.
            body: if sousou_algo::is_keyword_stuffed(&peer.about) { String::new() } else { peer.about.clone() },
            media_codes: codes,
            media_meta: MediaMeta::default(),
            media_fingerprint: 0,
            is_nsfw: peer.is_nsfw,
            has_vector: true,
            views: peer.avg_views as i32,
            forwards: 0,
            replies: 0,
            impressions: 0,
            clicks: 0,
            simhash: peer.simhash,
            published_at: peer.updated_at,
            indexed_at: chrono::Utc::now(),
        };

        self.ingest_document(peer_doc).await
    }

    /// Passes a document through SafetySentinel + ValueGate, enriches fingerprints/codes,
    /// stores metadata, indexes into Tantivy, and selectively vectorizes into Qdrant.
    pub async fn ingest_document(&self, doc: IndexedDocument) -> Result<()> {
        if let Some(doc) = self.store_document(doc).await? {
            self.embed_and_upsert(&[doc]).await;
        }
        Ok(())
    }

    /// Ingests a crawl's worth of documents, embedding the ones that get vectors in
    /// batches (one API round trip per 32 instead of one per post). Returns how many were
    /// stored; a blocked or failing document is skipped, not fatal.
    pub async fn ingest_documents(&self, docs: Vec<IndexedDocument>) -> usize {
        let mut stored = 0usize;
        let mut to_embed = Vec::new();
        for doc in docs {
            match self.store_document(doc).await {
                Ok(Some(doc)) => {
                    stored += 1;
                    to_embed.push(doc);
                }
                Ok(None) => stored += 1,
                Err(_) => {}
            }
        }
        for chunk in to_embed.chunks(32) {
            self.embed_and_upsert(chunk).await;
        }
        stored
    }

    async fn embed_and_upsert(&self, docs: &[IndexedDocument]) {
        // Documents are embedded as passages; only search queries get the query instruction.
        let inputs: Vec<String> = docs.iter().map(|d| format!("{} {} {}", d.title, d.peer_title, d.body)).collect();
        match self.embedder.embed_passages(&inputs).await {
            Ok(vecs) => {
                for (doc, vec) in docs.iter().zip(vecs) {
                    let _ = self.vector.upsert_vector(doc, &vec).await;
                }
                sousou_core::heartbeat::ok("embedding", Some(format!("{} docs", docs.len())));
            }
            Err(e) => sousou_core::heartbeat::err("embedding", e),
        }
    }

    /// Safety + value gate, enrichment, storage and lexical indexing. Returns the stored
    /// document when it should also get a vector.
    async fn store_document(&self, mut doc: IndexedDocument) -> Result<Option<IndexedDocument>> {
        let decision = match ValueGate::inspect(&doc) {
            Ok(d) => d,
            Err(SousouError::SafetyBlocked(reason)) => {
                warn!("SafetySentinel blocked doc {}: {}", doc.doc_id, reason);
                if doc.peer_id != 0 {
                    self.handle_blocked_document(doc.peer_id, &reason, 1).await;
                }
                return Err(SousouError::SafetyBlocked(reason));
            }
            Err(e) => return Err(e),
        };

        if decision == GateDecision::DropLowValueNoise {
            return Ok(None);
        }

        let full_text = format!("{} {}", doc.title, doc.body);
        if doc.media_codes.is_empty() {
            doc.media_codes = extract_media_codes(&full_text);
        }
        doc.is_nsfw = doc.is_nsfw || infer_nsfw_content(&full_text, &doc.media_codes);
        if doc.simhash == 0 {
            doc.simhash = compute_simhash(&full_text);
        }
        if doc.media_fingerprint == 0 {
            doc.media_fingerprint = compute_media_fingerprint(doc.doc_kind, &doc.media_meta);
        }
        doc.has_vector = decision == GateDecision::FullHybridVector;

        if self.is_cross_posted_ad(&doc).await {
            return Ok(None);
        }

        self.storage.upsert_document(&doc).await?;
        self.lexical.upsert_document(&doc)?;
        Ok((decision == GateDecision::FullHybridVector).then_some(doc))
    }

    /// A single message tripped the safety sentinel (the message itself is never indexed).
    /// A hard-block phrase takes the whole channel down. A minor + sexual co-occurrence
    /// holds the channel for a human (hidden from search, not expanded) instead of a silent
    /// blacklist, unless an admin already reviewed and approved it.
    /// The same promotional text already sits in at least two *other* channels: a placed ad.
    /// It must point at another chat; the advertiser's own copy (it names itself) is kept,
    /// and plain reposts of news without a foreign link are left alone.
    async fn is_cross_posted_ad(&self, doc: &IndexedDocument) -> bool {
        if !is_cross_post_candidate(doc) {
            return false;
        }
        let Ok(copies) = self.storage.list_documents_by_simhash(doc.simhash).await else {
            return false;
        };
        let others: std::collections::HashSet<i64> =
            copies.iter().map(|d| d.peer_id).filter(|p| *p != doc.peer_id).collect();
        others.len() >= CROSS_POST_MIN_PEERS - 1
    }

    /// Removes promotional text pasted into many channels (see [`Self::is_cross_posted_ad`])
    /// across the whole index. Returns how many posts were removed.
    pub async fn sweep_cross_posted_ads(&self) -> Result<usize> {
        let mut doomed = Vec::new();
        for simhash in self.storage.cross_posted_simhashes(CROSS_POST_MIN_PEERS).await? {
            for doc in self.storage.list_documents_by_simhash(simhash).await? {
                if is_cross_post_candidate(&doc) {
                    doomed.push(doc.doc_id);
                }
            }
        }
        if doomed.is_empty() {
            return Ok(0);
        }
        info!("Removing {} cross-posted ad copies", doomed.len());
        self.takedown_documents(&doomed).await?;
        Ok(doomed.len())
    }

    /// Re-embeds every vectorized document (channel cards and the posts the gate chose to
    /// vectorize) into the current vector collection: needed after switching the embedding
    /// model, whose new collection starts empty. Returns how many vectors were written.
    pub async fn rebuild_vectors(&self) -> Result<usize> {
        let mut written = 0usize;
        for peer in self.storage.list_all_peers().await? {
            let mut docs: Vec<IndexedDocument> = self
                .storage
                .list_peer_top_documents(peer.id, 100_000)
                .await?
                .into_iter()
                .filter(|d| d.has_vector)
                .collect();
            if let Ok(Some(card)) = self.storage.get_document(&format!("peer:{}", peer.id)).await {
                docs.push(card);
            }
            for chunk in docs.chunks(32) {
                let inputs: Vec<String> = chunk.iter().map(|d| format!("{} {} {}", d.title, d.peer_title, d.body)).collect();
                match self.embedder.embed_passages(&inputs).await {
                    Ok(vecs) => {
                        for (doc, vec) in chunk.iter().zip(vecs) {
                            if self.vector.upsert_vector(doc, &vec).await.is_ok() {
                                written += 1;
                            }
                        }
                    }
                    Err(e) => warn!("re-embedding {} docs of peer {} failed: {e}", chunk.len(), peer.id),
                }
            }
        }
        info!("Vector rebuild wrote {written} vectors");
        sousou_core::heartbeat::ok("vector_rebuild", format!("{written} vectors"));
        Ok(written)
    }

    /// Re-checks every stored post of a peer against the current rules (they change: lists
    /// are edited, new checks are added). Unsafe posts are removed and the peer is handled
    /// exactly as for a fresh hit; posts the gate now drops (lure ads, noise) are removed
    /// without touching the peer.
    pub async fn sweep_peer_documents(&self, peer_id: i64) -> Result<SweepOutcome> {
        let docs = self.storage.list_peer_top_documents(peer_id, 100_000).await?;
        let mut unsafe_ids = Vec::new();
        let mut dropped_ids = Vec::new();
        let mut first_reason = None;
        for doc in &docs {
            match ValueGate::inspect(doc) {
                Err(SousouError::SafetyBlocked(reason)) => {
                    warn!("Safety sweep removes doc {}: {}", doc.doc_id, reason);
                    unsafe_ids.push(doc.doc_id.clone());
                    first_reason.get_or_insert(reason);
                }
                Ok(GateDecision::DropLowValueNoise) => dropped_ids.push(doc.doc_id.clone()),
                _ => {}
            }
        }
        if !dropped_ids.is_empty() {
            self.takedown_documents(&dropped_ids).await?;
        }
        if let Some(reason) = &first_reason {
            self.takedown_documents(&unsafe_ids).await?;
            self.handle_blocked_document(peer_id, reason, unsafe_ids.len() as u32).await;
        }
        Ok(SweepOutcome { unsafe_removed: unsafe_ids.len(), dropped: dropped_ids.len() })
    }

    /// A post failed the safety rules (it has already been refused or removed). A
    /// hard-block term takes the whole channel down. Otherwise the post alone goes; the
    /// channel is hidden for a human only once it has had `HOLD_AFTER_POST_HITS` such posts
    /// (stray hits in a big channel are usually bad reposts, not the channel).
    async fn handle_blocked_document(&self, peer_id: i64, reason: &str, hits: u32) {
        // A hard-block term in one post hides the channel at once, but for a human to
        // confirm rather than as a permanent blacklist: news and channel rules once took
        // 200k-member channels down. (In a channel's own name or description it still
        // takes the channel down outright; see `ingest_peer`.)
        if reason.contains("zero-tolerance") {
            // Even a channel a human approved goes back for review on a hard-block hit.
            if let Ok(Some(peer)) = self.storage.get_peer(peer_id).await {
                if peer.status == "active" {
                    let _ = self.storage.set_peer_status(peer_id, "pending").await;
                }
            }
            self.record_safety_review(peer_id, "review", "csam_suspect", &format!("帖子命中硬拦截词：{reason}")).await;
            return;
        }
        if let Ok(Some(prior)) = self.storage.get_peer_review(peer_id).await {
            if prior.source == "admin" && prior.verdict == "accept" {
                return; // approved by a human: drop just this message
            }
        }
        let total = self.add_safety_post_hits(peer_id, hits).await;
        if total < *HOLD_AFTER_POST_HITS {
            info!("Removed 1 unsafe post of peer {peer_id} ({total} so far): {reason}");
            return;
        }
        if let Ok(Some(peer)) = self.storage.get_peer(peer_id).await {
            if peer.status == "active" {
                let _ = self.storage.set_peer_status(peer_id, "pending").await;
            }
        }
        self.record_safety_review(peer_id, "review", "csam_suspect", &format!("消息命中（{total} 条）：{reason}")).await;
    }

    /// Running count of a peer's posts removed by the safety rules, kept across restarts
    /// (one small settings row; hits are rare).
    async fn add_safety_post_hits(&self, peer_id: i64, hits: u32) -> u32 {
        let mut map: std::collections::HashMap<String, u32> = self
            .storage
            .get_setting(SAFETY_HITS_KEY)
            .await
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let total = {
            let n = map.entry(peer_id.to_string()).or_insert(0);
            *n += hits;
            *n
        };
        if let Ok(value) = serde_json::to_value(&map) {
            let _ = self.storage.put_setting(SAFETY_HITS_KEY, &value).await;
        }
        total
    }

    async fn record_safety_review(&self, peer_id: i64, verdict: &str, reason_code: &str, note: &str) {
        let _ = self
            .storage
            .record_peer_review(&PeerReview {
                peer_id,
                verdict: verdict.into(),
                reason_code: reason_code.into(),
                source: "rules".into(),
                note: note.into(),
                reviewed_at: chrono::Utc::now(),
            })
            .await;
    }

    pub async fn search(&self, req: SearchRequest) -> Result<SearchResponse> {
        self.pipeline.execute(req).await
    }

    /// Settings key under which hot-tuned ranking weights are persisted.
    pub const WEIGHTS_SETTING_KEY: &'static str = "ranking_weights";

    /// Restores ranking weights saved from the admin console, if any. Returns true when applied.
    pub async fn load_persisted_weights(&self) -> Result<bool> {
        let Some(value) = self.storage.get_setting(Self::WEIGHTS_SETTING_KEY).await? else {
            return Ok(false);
        };
        match serde_json::from_value::<RankingWeights>(value) {
            Ok(w) => {
                *self.weights.write() = w;
                Ok(true)
            }
            Err(e) => {
                warn!("Ignoring persisted ranking weights that no longer parse: {e}");
                Ok(false)
            }
        }
    }

    /// Applies new ranking weights immediately and persists them across restarts.
    pub async fn update_weights(&self, weights: RankingWeights) -> Result<()> {
        let value = serde_json::to_value(&weights)
            .map_err(|e| SousouError::Internal(format!("serialize weights failed: {e}")))?;
        self.storage.put_setting(Self::WEIGHTS_SETTING_KEY, &value).await?;
        *self.weights.write() = weights;
        Ok(())
    }

    /// Removes documents from storage, the lexical index and the vector index.
    pub async fn takedown_documents(&self, doc_ids: &[String]) -> Result<usize> {
        if doc_ids.is_empty() {
            return Ok(0);
        }
        let removed = self.storage.delete_documents(doc_ids).await?;
        self.lexical.remove_documents(doc_ids)?;
        // Recall serves documents straight from index payloads without re-reading storage,
        // so a leftover vector would resurface the content: fail loudly so the admin retries
        // (every step above is idempotent).
        self.vector.remove_documents(doc_ids).await.map_err(|e| {
            SousouError::Index(format!("removed from storage and full-text index, but vector delete failed (retry): {e}"))
        })?;
        Ok(removed)
    }

    /// Removes a peer that is not searchable content (a bot or personal account picked up
    /// by link discovery): drops its card and documents and marks it `dead`, without the
    /// blacklist rule a moderation takedown adds.
    pub async fn retire_peer(&self, peer_id: i64) -> Result<usize> {
        let mut doc_ids = self.storage.list_peer_document_ids(peer_id).await?;
        let card_id = format!("peer:{peer_id}");
        if !doc_ids.contains(&card_id) {
            doc_ids.push(card_id);
        }
        let removed = self.takedown_documents(&doc_ids).await?;
        self.storage.set_peer_status(peer_id, "dead").await?;
        Ok(removed)
    }

    /// Takes a whole channel/group out of search: deletes its card and every indexed
    /// message, marks the peer blacklisted and (optionally) adds a blacklist rule so
    /// crawlers and searches keep excluding it.
    pub async fn takedown_peer(&self, peer_id: i64, reason: &str, add_rule: bool) -> Result<usize> {
        let mut doc_ids = self.storage.list_peer_document_ids(peer_id).await?;
        let card_id = format!("peer:{peer_id}");
        if !doc_ids.contains(&card_id) {
            doc_ids.push(card_id);
        }
        let removed = self.takedown_documents(&doc_ids).await?;
        if add_rule {
            self.storage
                .add_blacklist_rule("peer_id", &peer_id.to_string(), reason)
                .await?;
        }
        self.storage.set_peer_status(peer_id, "blacklisted").await?;
        Ok(removed)
    }

    /// Recomputes TGCred PageRank & Impersonation Scam flags across the entire peer graph.
    pub async fn recompute_tgcred_graph(&self) -> Result<usize> {
        // Retired and taken-down peers would skew the normalisation of everyone else.
        let peers: Vec<TgPeer> = self
            .storage
            .list_all_peers()
            .await?
            .into_iter()
            .filter(|p| matches!(p.status.as_str(), "active" | "pending"))
            .collect();
        let edges = self.storage.list_graph_edges().await?;
        if peers.is_empty() {
            return Ok(0);
        }

        let outputs = compute_tgcred_and_scam_risk(&peers, &edges, 30, 0.85);
        let batch: Vec<(i64, f64, bool)> = outputs
            .into_iter()
            .map(|o| (o.peer_id, o.tgcred_score, o.impersonation_risk))
            .collect();
        let count = batch.len();
        self.storage.update_peer_scores(&batch).await?;

        // Content quality, from the same live peers plus their post statistics.
        let stats = self.storage.peer_content_stats().await?;
        let now = chrono::Utc::now();
        let quality: Vec<(i64, f64)> = peers
            .iter()
            .map(|p| (p.id, sousou_algo::content_quality(p, stats.get(&p.id), now)))
            .collect();
        self.storage.update_peer_quality(&quality).await?;
        sousou_core::heartbeat::ok("tgcred", format!("{count} peers"));
        Ok(count)
    }

    /// Builds an in-Bot secondary aggregation preview card (channel bio + top posts + similar channels).
    pub async fn build_peer_preview(&self, peer_id: i64) -> Result<PeerPreviewCard> {
        let peer = self
            .storage
            .get_peer(peer_id)
            .await?
            .ok_or_else(|| SousouError::NotFound(format!("peer {peer_id} not found")))?;
        let top_documents = self.storage.list_peer_top_documents(peer_id, 5).await?;
        let edges = self.storage.list_graph_edges().await?;
        let related_ids: Vec<i64> = edges
            .into_iter()
            .filter_map(|e| {
                if e.src_peer_id == peer_id {
                    Some(e.dst_peer_id)
                } else if e.dst_peer_id == peer_id {
                    Some(e.src_peer_id)
                } else {
                    None
                }
            })
            .take(5)
            .collect();
        let similar_map = self.storage.get_peers_batch(&related_ids).await?;
        let mut similar_peers: Vec<TgPeer> = similar_map.into_values().collect();
        similar_peers.sort_by(|a, b| b.tgcred_score.total_cmp(&a.tgcred_score));

        Ok(PeerPreviewCard {
            peer,
            top_documents,
            similar_peers,
        })
    }
}
