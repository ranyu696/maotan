use crate::ads::AdAuctionEngine;
use crate::query::QueryHydrator;
use crate::simhash::hamming_distance;
use crate::video_vertical::evaluate_video_quality;
use chrono::Utc;
use futures::future::join_all;
use sousou_core::*;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

/// Twitter `Home-Mixer` inspired 7-stage asynchronous retrieval & ranking pipeline:
/// 1. QueryHydrator -> 2. CandidateSources (Tantivy + Qdrant) -> 3. FeatureHydrator
/// -> 4. VisibilityFilter -> 5. HeavyRanker (White-box) -> 6. DiversitySelector -> 7. SideEffects
pub struct HomeMixerPipeline {
    hydrator: QueryHydrator,
    sources: Vec<Arc<dyn CandidateSource>>,
    storage: Arc<dyn StorageRepository>,
    ads: AdAuctionEngine,
    weights: SharedWeights,
    uv_reward_cents: i64,
}

impl HomeMixerPipeline {
    pub fn new(
        storage: Arc<dyn StorageRepository>,
        embedder: Option<Arc<dyn Embedder>>,
        sources: Vec<Arc<dyn CandidateSource>>,
        weights: SharedWeights,
        uv_reward_cents: i64,
    ) -> Self {
        let hydrator = QueryHydrator::new(storage.clone(), embedder);
        let ads = AdAuctionEngine::new(storage.clone());
        Self {
            hydrator,
            sources,
            storage,
            ads,
            weights,
            uv_reward_cents,
        }
    }

    pub async fn execute(&self, req: SearchRequest) -> Result<SearchResponse> {
        let started = Instant::now();
        let page = req.page.max(1);
        let page_size = req.page_size.clamp(1, 30);

        // Stage 1: Query Hydration (CJK normalization, MediaCode extraction, synonym expansion, vector)
        let hydrated = self.hydrator.hydrate(&req).await?;

        // Stage 2: Parallel Multi-Source Candidate Retrieval (Earlybird Tantivy + TwHIN Qdrant)
        let recall_limit = (page * page_size * 8).clamp(80, 400);
        let futs = self
            .sources
            .iter()
            .map(|src| src.retrieve(&hydrated, &req, recall_limit));
        let source_batches = join_all(futs).await;

        let mut merged: HashMap<String, RecalledCandidate> = HashMap::new();
        for batch in source_batches.into_iter().flatten() {
            for cand in batch {
                merged
                    .entry(cand.document.doc_id.clone())
                    .and_modify(|existing| {
                        if cand.lexical_rank.is_some() {
                            existing.lexical_rank = cand.lexical_rank;
                            existing.lexical_score = existing.lexical_score.max(cand.lexical_score);
                        }
                        if cand.vector_rank.is_some() {
                            existing.vector_rank = cand.vector_rank;
                            existing.vector_score = existing.vector_score.max(cand.vector_score);
                        }
                    })
                    .or_insert(cand);
            }
        }

        // Stage 3: Feature Hydration (Peer TGCred, subscriber count, scam impersonation flag)
        let peer_ids: Vec<i64> = merged
            .values()
            .map(|c| c.document.peer_id)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let peers_map = self.storage.get_peers_batch(&peer_ids).await?;
        // One blacklist lookup for all candidate peers, not one per candidate.
        let mut peer_keys: Vec<(i64, Option<String>)> = Vec::new();
        let mut seen_peers = std::collections::HashSet::new();
        for cand in merged.values() {
            if seen_peers.insert(cand.document.peer_id) {
                peer_keys.push((cand.document.peer_id, cand.document.peer_username.clone()));
            }
        }
        let blacklisted = self.storage.blacklisted_peers(&peer_keys).await.unwrap_or_default();

        // Stage 4: Visibility & Vertical Sub-Filter (Blacklist + Safe-iOS + Video [>15m / 4K / Sub])
        let mut visible_candidates = Vec::with_capacity(merged.len());
        let mut safe_ios_filtered_count = 0usize;

        for (_, cand) in merged {
            let doc = &cand.document;
            if let Some(peer) = peers_map.get(&doc.peer_id) {
                // Only `active` peers are searchable: blacklisted (taken down), pending
                // (held by curation for review) and dead (retired) peers stay hidden.
                if matches!(peer.status.as_str(), "blacklisted" | "pending" | "dead") {
                    continue;
                }
            }
            if blacklisted.contains(&doc.peer_id) {
                continue;
            }

            if let Some(forced_uname) = &hydrated.forced_peer_username {
                let matches_uname = doc
                    .peer_username
                    .as_ref()
                    .map(|u| u.eq_ignore_ascii_case(forced_uname))
                    .unwrap_or(false);
                if !matches_uname {
                    continue;
                }
            }

            if let Some(cat) = req.category_filter {
                if doc.doc_kind != cat {
                    continue;
                }
            }

            // Safe-iOS bot protection: shield main bot from explicit NSFW items
            let adult_peer = peers_map.get(&doc.peer_id).is_some_and(|p| p.is_nsfw);
            if req.bot_profile == BotProfileMode::SafeIos && (doc.is_nsfw || adult_peer) {
                safe_ios_filtered_count += 1;
                continue;
            }

            // Targeted video vertical sub-filters
            if !passes_video_sub_filter(doc, req.video_filter) {
                continue;
            }

            visible_candidates.push(cand);
        }

        // Stage 5: Light RRF + White-box Heavy Ranker
        let max_bm25 = visible_candidates
            .iter()
            .map(|c| c.lexical_score)
            .fold(0.0f64, f64::max)
            .max(1e-6);

        let w = self.weights.read().clone();

        // Relevance gate: quality signals (TGCred, engagement, freshness...) only order
        // results that actually match. A candidate must match the query lexically with
        // reasonable strength, hit a media code exactly, or be a strong semantic neighbour;
        // weak partial matches and noise from the vector recall are dropped rather than
        // padded into the page.
        let code_hit = |doc: &IndexedDocument| {
            !hydrated.extracted_codes.is_empty()
                && hydrated
                    .extracted_codes
                    .iter()
                    .any(|qc| doc.media_codes.iter().any(|dc| dc.eq_ignore_ascii_case(qc)))
        };
        visible_candidates.retain(|c| {
            let lexical_ok = c.lexical_rank.is_some() && c.lexical_score / max_bm25 >= w.min_relative_bm25;
            let vector_ok = c.vector_score >= w.min_vector_similarity;
            lexical_ok || vector_ok || code_hit(&c.document)
        });

        let now = Utc::now();
        let mut scored_hits: Vec<RankedHit> = Vec::with_capacity(visible_candidates.len());

        for cand in visible_candidates {
            let doc = cand.document;
            let peer = peers_map.get(&doc.peer_id);
            let peer_tgcred = peer.map(|p| p.tgcred_score).unwrap_or(0.18);
            let peer_members = peer.map(|p| p.member_count).unwrap_or(0);
            let impersonation_warning = peer.map(|p| p.impersonation_risk).unwrap_or(false);

            // Reciprocal Rank Fusion baseline
            let rrf_lex = cand.lexical_rank.map(|r| 1.0 / (60.0 + r as f64)).unwrap_or(0.0);
            let rrf_vec = cand.vector_rank.map(|r| 1.0 / (60.0 + r as f64)).unwrap_or(0.0);
            let rrf_base = (rrf_lex + rrf_vec) * 15.0;

            // Exact MediaCode match boost (e.g. SSNI-888 / FC2-PPV-3192841)
            let has_exact_code_hit = code_hit(&doc);
            let media_code_exact_boost = if has_exact_code_hit {
                w.media_code_exact_boost
            } else {
                0.0
            };

            let norm_bm25 = (cand.lexical_score / max_bm25).clamp(0.0, 1.0);
            let bm25_component = norm_bm25 * w.bm25_weight;
            let vector_component = cand.vector_score.clamp(0.0, 1.0) * w.vector_weight;
            let tgcred_component = peer_tgcred.clamp(0.0, 1.0) * w.tgcred_weight;

            // Video full-feature quality vs 30s VIP bait penalty
            let vid_eval = evaluate_video_quality(doc.doc_kind, &doc.title, &doc.body, &doc.media_meta);
            let video_quality_component = vid_eval.quality_score * w.video_quality_weight;
            let bait_clip_penalty = if vid_eval.is_bait_clip {
                w.bait_clip_penalty
            } else {
                0.0
            };

            // Organic engagement (log-scaled views + forwards + subscribers)
            let eng_raw = ((doc.views.max(0) as f64 + 1.0).ln() / 12.0
                + (doc.forwards.max(0) as f64 + 1.0).ln() / 10.0
                + (peer_members.max(0) as f64 + 1.0).ln() / 14.0)
                / 3.0;
            let engagement_component = eng_raw.clamp(0.0, 1.0) * w.engagement_weight;
            let quality_component = peer.map(|p| p.quality_score).unwrap_or(0.4).clamp(0.0, 1.0) * w.quality_weight;

            // Personal taste: adult results shift with what this user has shown they want.
            // Adult content is never a penalty by itself, and an adult search wants it.
            let adult_result = doc.is_nsfw || peer.is_some_and(|p| p.is_nsfw);
            let interest_component = if adult_result {
                let taste = (hydrated.adult_affinity.unwrap_or(0.5) - 0.5) * 2.0 * w.adult_interest_weight;
                if hydrated.inferred_nsfw_intent { taste.max(0.0) } else { taste }
            } else {
                0.0
            };

            // Exponential half-life freshness decay
            let age_hours = (now - doc.published_at).num_minutes().max(0) as f64 / 60.0;
            let lambda = std::f64::consts::LN_2 / w.freshness_half_life_hours.max(1.0);
            let freshness_component = (-lambda * age_hours).exp() * w.freshness_weight;

            // Bayesian smoothed CTR: (clicks + alpha * prior) / (impressions + alpha)
            let bayesian_ctr = (doc.clicks as f64 + 20.0 * 0.04) / (doc.impressions as f64 + 20.0);
            let bayesian_ctr_component = (bayesian_ctr * 4.0).clamp(0.0, 1.0) * w.bayesian_ctr_weight;

            // Mild user category affinity boost
            let affinity = hydrated
                .user_category_affinity
                .get(&doc.doc_kind)
                .copied()
                .unwrap_or(0.0);
            let user_affinity_component = affinity * w.user_affinity_weight;

            let impersonation_penalty = if impersonation_warning {
                w.impersonation_scam_penalty
            } else {
                0.0
            };

            let relevance_score = (rrf_base
                + media_code_exact_boost
                + bm25_component
                + vector_component
                + tgcred_component
                + video_quality_component
                + engagement_component
                + quality_component
                + interest_component
                + freshness_component
                + bayesian_ctr_component
                + user_affinity_component
                - impersonation_penalty
                - bait_clip_penalty)
                .max(0.001);

            let final_score = match req.sort_mode {
                SortMode::Relevance => relevance_score,
                SortMode::Newest => {
                    doc.published_at.timestamp() as f64 / 1_000_000_000.0 + relevance_score * 0.01
                }
                SortMode::Popular => {
                    (doc.views as f64 + 1.0).ln() + peer_tgcred * 2.0 - bait_clip_penalty * 4.0
                }
            };

            let breakdown = if req.explain {
                Some(ScoreBreakdown {
                    rrf_base,
                    media_code_exact_boost,
                    bm25_component,
                    vector_component,
                    tgcred_component,
                    video_quality_component,
                    engagement_component,
                    quality_component,
                    interest_component,
                    freshness_component,
                    bayesian_ctr_component,
                    user_affinity_component,
                    impersonation_penalty,
                    bait_clip_penalty,
                    final_score,
                })
            } else {
                None
            };

            scored_hits.push(RankedHit {
                document: doc,
                peer_tgcred,
                peer_member_count: peer_members,
                impersonation_warning,
                is_short_preview_clip: vid_eval.is_short_preview,
                folded_similar_count: 0,
                score: final_score,
                breakdown,
            });
        }

        scored_hits.sort_by(|a, b| b.score.total_cmp(&a.score));

        // Stage 6: DiversitySelector (Text SimHash folding + MediaContentHash folding + per-peer cap)
        let mut selected: Vec<RankedHit> = Vec::new();
        let mut peer_page_counts: HashMap<i64, usize> = HashMap::new();

        'cand_loop: for hit in scored_hits {
            // 6a. Cross-channel clone folding (SimHash Hamming <= threshold OR identical video fingerprint)
            for primary in &mut selected {
                let text_clone = hit.document.simhash != 0
                    && primary.document.simhash != 0
                    && hamming_distance(hit.document.simhash, primary.document.simhash)
                        <= w.simhash_hamming_threshold;

                let same_video_source = hit.document.media_fingerprint != 0
                    && hit.document.media_fingerprint == primary.document.media_fingerprint;

                if text_clone || same_video_source {
                    primary.folded_similar_count += 1;
                    continue 'cand_loop;
                }
            }

            // 6b. Per-peer diversity cap within each page bucket
            if hydrated.forced_peer_username.is_none() {
                let page_bucket = selected.len() / page_size;
                // Key by (page_bucket, peer_id) conceptually; reset map per page boundary
                let key = (page_bucket as i64) * 1_000_000_000_000 + hit.document.peer_id.abs();
                let count = peer_page_counts.entry(key).or_insert(0);
                if *count >= w.max_per_peer_per_page {
                    continue;
                }
                *count += 1;
            }

            selected.push(hit);
        }

        let total_candidates = selected.len();
        let start_idx = (page - 1) * page_size;
        let has_next_page = total_candidates > start_idx + page_size;
        let page_hits: Vec<RankedHit> = selected
            .into_iter()
            .skip(start_idx)
            .take(page_size)
            .collect();

        // Stage 7: SideEffects (Ad Auction, Impressions, Group Owner UV Revenue Flywheel, Search Log)
        let (top_ad, button_sponsor) = if page == 1 {
            self.ads.select_ads(&hydrated, req.bot_profile).await
        } else {
            (None, None)
        };

        let shown_ids: Vec<String> = page_hits.iter().map(|h| h.document.doc_id.clone()).collect();
        let _ = self.storage.record_impressions(&shown_ids).await;

        if let (Some(gid), Some(uid)) = (req.source_group_id, req.tg_user_id) {
            if !page_hits.is_empty() {
                let _ = self
                    .storage
                    .record_group_search_uv(gid, uid, self.uv_reward_cents)
                    .await;
            }
        }

        let latency_ms = started.elapsed().as_millis() as u64;
        let cat_label = req
            .category_filter
            .map(|c| c.as_str())
            .unwrap_or("all");
        let _ = self
            .storage
            .record_search_log(
                req.tg_user_id,
                req.source_group_id,
                if req.bot_profile == BotProfileMode::SafeIos {
                    "safe_ios"
                } else {
                    "full_access"
                },
                &req.raw_query,
                cat_label,
                total_candidates,
                latency_ms,
                if req.source_group_id.is_some() {
                    "group"
                } else {
                    "private"
                },
            )
            .await;

        Ok(SearchResponse {
            query: req.raw_query,
            normalized_query: hydrated.normalized_text,
            extracted_codes: hydrated.extracted_codes,
            total_candidates,
            page,
            page_size,
            has_next_page,
            safe_ios_filtered_count,
            latency_ms,
            top_ad,
            button_sponsor,
            hits: page_hits,
        })
    }
}

fn passes_video_sub_filter(doc: &IndexedDocument, filter: VideoSubFilter) -> bool {
    match filter {
        VideoSubFilter::All => true,
        VideoSubFilter::LongForm15m => {
            doc.doc_kind == DocKind::Video && doc.media_meta.duration_secs.unwrap_or(0) >= 900
        }
        VideoSubFilter::Hd4K => doc.doc_kind == DocKind::Video && doc.media_meta.is_hd_or_4k(),
        VideoSubFilter::Subtitled => {
            doc.doc_kind == DocKind::Video
                && (doc.media_meta.has_chinese_sub
                    || doc.title.contains("中字")
                    || doc.body.contains("中文字幕"))
        }
        VideoSubFilter::CollectionPack => {
            doc.media_meta.is_collection_pack
                || doc.title.contains("合集")
                || doc.title.contains("全集")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simhash::compute_simhash;
    use crate::tgcred::compute_tgcred_and_scam_risk;
    use crate::video_vertical::{compute_media_fingerprint, extract_media_codes, SafetySentinel};

    #[test]
    fn test_media_code_bidirectional_extraction() {
        let codes = extract_media_codes("高清中字 ssni888 与 FC2 PPV 3192841 合集");
        assert!(codes.contains(&"SSNI-888".to_string()));
        assert!(codes.contains(&"SSNI888".to_string()));
        assert!(codes.contains(&"FC2-PPV-3192841".to_string()));
        assert!(codes.contains(&"FC23192841".to_string()));
    }

    #[test]
    fn test_safety_sentinel_blocks_csam_redlines() {
        assert!(SafetySentinel::check_text("正常成人高清无码中字合集").is_ok());
        assert!(SafetySentinel::check_text("出售儿童色情资源链接").is_err());
        assert!(SafetySentinel::check_text("反差少女萝莉白虎学生").is_err(), "minor term + sexual context");
        assert!(SafetySentinel::check_text("萝莉塔洋装穿搭分享").is_ok(), "minor-coded word alone is not blocked in content");
        assert!(SafetySentinel::check_query("萝莉").is_err(), "but it is refused as a search query");
        assert!(SafetySentinel::check_query("ssni888").is_ok());
        // Ordinary text must not trip the minor + sexual co-occurrence rule.
        assert!(SafetySentinel::check_text("儿童色彩画启蒙教程").is_ok());
        assert!(SafetySentinel::check_text("小学生黄冈数学试卷合集").is_ok());
        assert!(SafetySentinel::check_text("child travel tips for Essex").is_ok());
        assert!(SafetySentinel::needs_age_review("学生福利 食堂优惠").is_none());
    }

    #[test]
    fn test_tgcred_demotes_and_flags_zombie_scam_impersonator() {
        let now = Utc::now();
        let peers = vec![
            TgPeer {
                id: 1,
                username: Some("alpha_lab".into()),
                invite_hash: None,
                peer_type: "channel".into(),
                title: "Web3 链上阿尔法研究院".into(),
                about: "".into(),
                member_count: 42_000,
                online_count: 0,
                avg_views: 15_000.0,
                active_posters_ratio: 0.0,
                tgcred_score: 0.15,
                impersonation_risk: false,
                is_nsfw: false,
                simhash: 0,
                status: "active".into(),
                quality_score: 0.5,
                resident_account_id: None,
                last_crawled_msg_id: 0,
                last_message_at: Some(now),
                updated_at: now,
            },
            TgPeer {
                id: 2,
                username: Some("rust_news".into()),
                invite_hash: None,
                peer_type: "channel".into(),
                title: "Rust 中文日报".into(),
                about: "".into(),
                member_count: 18_000,
                online_count: 0,
                avg_views: 6_000.0,
                active_posters_ratio: 0.0,
                tgcred_score: 0.15,
                impersonation_risk: false,
                is_nsfw: false,
                simhash: 0,
                status: "active".into(),
                quality_score: 0.5,
                resident_account_id: None,
                last_crawled_msg_id: 0,
                last_message_at: Some(now),
                updated_at: now,
            },
            // Fake scam clone with 85,000 zombie subscribers, 30 views, 0 inbound references!
            TgPeer {
                id: 999,
                username: Some("alpha_lab_vip88".into()),
                invite_hash: None,
                peer_type: "channel".into(),
                title: "Web3 链上阿尔法研究院【官方客服VIP】".into(),
                about: "".into(),
                member_count: 85_000,
                online_count: 0,
                avg_views: 30.0,
                active_posters_ratio: 0.0,
                tgcred_score: 0.15,
                impersonation_risk: false,
                is_nsfw: false,
                simhash: 0,
                status: "active".into(),
                quality_score: 0.5,
                resident_account_id: None,
                last_crawled_msg_id: 0,
                last_message_at: Some(now),
                updated_at: now,
            },
        ];

        // Peer 2 forwards Peer 1 (genuine endorsement)
        let edges = vec![GraphEdge {
            src_peer_id: 2,
            dst_peer_id: 1,
            edge_kind: EdgeKind::Forward,
            weight: 3.0,
        }];

        let out = compute_tgcred_and_scam_risk(&peers, &edges, 25, 0.85);
        let real = out.iter().find(|o| o.peer_id == 1).unwrap();
        let scam = out.iter().find(|o| o.peer_id == 999).unwrap();

        assert!(real.tgcred_score > 0.60);
        assert!(!real.impersonation_risk);
        assert!(scam.impersonation_risk, "zombie impersonator must be flagged");
        assert!(scam.tgcred_score < 0.10, "zombie impersonator must be heavily damped");
    }

    #[test]
    fn test_media_fingerprint_catches_renamed_repost_videos() {
        let m1 = MediaMeta {
            duration_secs: Some(3612),
            file_size_bytes: Some(1_850_000_000),
            width: Some(1920),
            height: Some(1080),
            has_direct_media: true,
            ..Default::default()
        };
        let m2 = MediaMeta {
            duration_secs: Some(3613), // 1s encoding variance within bucket
            file_size_bytes: Some(1_852_000_000),
            width: Some(1920),
            height: Some(1080),
            has_direct_media: true,
            ..Default::default()
        };
        let fp1 = compute_media_fingerprint(DocKind::Video, &m1);
        let fp2 = compute_media_fingerprint(DocKind::Video, &m2);
        assert_ne!(fp1, 0);
        assert_eq!(fp1, fp2);

        let s1 = compute_simhash("今日重磅更新全网首发独家4K蓝光无码高清中文字幕正片合集第一弹直出秒播欢迎订阅频道 @matrix_01");
        let s2 = compute_simhash("今日重磅更新全网首发独家4K蓝光无码高清中文字幕正片合集第一弹直出秒播欢迎订阅频道 @matrix_02");
        assert!(hamming_distance(s1, s2) <= 3);
    }
}
