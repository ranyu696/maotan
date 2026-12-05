use crate::query::normalize_cjk;
use sousou_core::{AdCampaign, BotProfileMode, HydratedQuery, SponsoredSlot, StorageRepository};
use std::sync::Arc;

/// Keyword auction & sponsor carousel selector:
/// Ranks competing ads by `EffectiveScore = Bid_CPM * QualityMultiplier(CTR)`
/// so high-bid, relevant ads win top placement without rewarding spammy zero-CTR banners.
pub struct AdAuctionEngine {
    storage: Arc<dyn StorageRepository>,
}

impl AdAuctionEngine {
    pub fn new(storage: Arc<dyn StorageRepository>) -> Self {
        Self { storage }
    }

    pub async fn select_ads(
        &self,
        query: &HydratedQuery,
        bot_profile: BotProfileMode,
    ) -> (Option<SponsoredSlot>, Option<SponsoredSlot>) {
        let include_nsfw = bot_profile == BotProfileMode::FullAccess;
        let Ok(campaigns) = self.storage.list_active_ads(include_nsfw).await else {
            return (None, None);
        };

        let mut best_top: Option<(f64, &AdCampaign)> = None;
        let mut best_btn: Option<(f64, &AdCampaign)> = None;

        for ad in &campaigns {
            let quality_ctr = (ad.clicks as f64 + 2.0) / (ad.impressions as f64 + 50.0);
            let quality_factor = (0.6 + quality_ctr * 8.0).clamp(0.5, 2.5);

            match ad.placement.as_str() {
                "top_keyword" => {
                    let match_boost = Self::keyword_match_score(ad, &query.normalized_text);
                    if match_boost > 0.0 {
                        let rank_score = (ad.bid_cpm_cents as f64) * quality_factor * match_boost;
                        if best_top.map(|(s, _)| rank_score > s).unwrap_or(true) {
                            best_top = Some((rank_score, ad));
                        }
                    }
                }
                "button_sponsor" => {
                    let kw_boost = if ad.keywords.is_empty() {
                        1.0
                    } else {
                        Self::keyword_match_score(ad, &query.normalized_text).max(0.7)
                    };
                    let rank_score = (ad.bid_cpm_cents as f64) * quality_factor * kw_boost;
                    if best_btn.map(|(s, _)| rank_score > s).unwrap_or(true) {
                        best_btn = Some((rank_score, ad));
                    }
                }
                _ => {}
            }
        }

        let top_slot = if let Some((_, ad)) = best_top {
            let _ = self.storage.charge_ad_impression(ad.id).await;
            Some(SponsoredSlot {
                campaign_id: ad.id,
                title: ad.title.clone(),
                target_url: ad.target_url.clone(),
                advertiser: ad.advertiser.clone(),
            })
        } else {
            None
        };

        let btn_slot = if let Some((_, ad)) = best_btn {
            let _ = self.storage.charge_ad_impression(ad.id).await;
            Some(SponsoredSlot {
                campaign_id: ad.id,
                title: ad.title.clone(),
                target_url: ad.target_url.clone(),
                advertiser: ad.advertiser.clone(),
            })
        } else {
            None
        };

        (top_slot, btn_slot)
    }

    fn keyword_match_score(ad: &AdCampaign, norm_query: &str) -> f64 {
        if ad.keywords.is_empty() {
            return 0.65; // Global fallback campaign
        }
        for kw in &ad.keywords {
            let nkw = normalize_cjk(kw);
            if nkw.is_empty() {
                continue;
            }
            if norm_query == nkw {
                return 1.6; // Exact match bonus
            }
            if ad.match_mode != "exact" && (norm_query.contains(&nkw) || nkw.contains(norm_query)) {
                return 1.0;
            }
        }
        0.0
    }
}
