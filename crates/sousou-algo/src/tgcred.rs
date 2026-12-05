use sousou_core::{GraphEdge, TgPeer};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct PeerScoreOutput {
    pub peer_id: i64,
    pub tgcred_score: f64,
    pub impersonation_risk: bool,
}

/// Twitter `Tweepcred`-inspired PageRank authority & anti-scam impersonation detector.
///
/// 1. Runs weighted PageRank over Forward (1.0), Official Similar Recommendation (0.75),
///    Mention (0.45), and Link (0.35) edges.
///    Link farms are discounted: links between chats that share one description (one
///    operator promoting its own network) carry no weight, mutual links count half, and a
///    chat's vote is split over *all* its links, not just the ones to chats we index —
///    otherwise a group listing seven handles, two of them indexed, hands those two its
///    whole vote.
/// 2. Blends in audience size (log-scaled members): the crawled graph is a thin slice of
///    Telegram, so most large channels have no indexed inbound links at all.
/// 3. Applies a Zombie Subscriber View-Ratio Damping Factor so channels with 80,000 bought
///    dead bots and 40 views cannot fake authority.
/// 4. Detects Impersonation Scam Clones (`⚠️ 疑似高仿刷量`): channels whose normalized core title
///    collides with a high-TGCred authority peer (`tgcred >= 0.55`) while having near-zero
///    inbound graph authority and suspicious subscriber/view ratios.
pub fn compute_tgcred_and_scam_risk(
    peers: &[TgPeer],
    edges: &[GraphEdge],
    iterations: usize,
    damping: f64,
) -> Vec<PeerScoreOutput> {
    if peers.is_empty() {
        return Vec::new();
    }

    let n = peers.len();
    let id_to_idx: HashMap<i64, usize> = peers
        .iter()
        .enumerate()
        .map(|(idx, p)| (p.id, idx))
        .collect();

    // Build outgoing adjacency list: src -> Vec<(dst_idx, weighted_edge)>
    let mut outgoing: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    let mut out_weight_sum: Vec<f64> = vec![0.0; n];
    let mut inbound_edge_count: Vec<usize> = vec![0; n];

    let operator_key: Vec<Option<String>> = peers.iter().map(|p| operator_fingerprint(&p.about)).collect();
    let linked: std::collections::HashSet<(i64, i64)> = edges.iter().map(|e| (e.src_peer_id, e.dst_peer_id)).collect();
    for e in edges {
        if e.src_peer_id == e.dst_peer_id {
            continue;
        }
        let Some(&u) = id_to_idx.get(&e.src_peer_id) else {
            continue;
        };
        let mut w = (e.weight * e.edge_kind.base_weight()).max(0.05);
        // Every link spends a share of the vote, even one to a chat we do not index.
        out_weight_sum[u] += w;
        let Some(&v) = id_to_idx.get(&e.dst_peer_id) else {
            continue;
        };
        if operator_key[u].is_some() && operator_key[u] == operator_key[v] {
            continue; // one operator's own network: self-promotion, not endorsement
        }
        if linked.contains(&(e.dst_peer_id, e.src_peer_id)) {
            w *= 0.5; // 互推: a traded link
        }
        outgoing[u].push((v, w));
        inbound_edge_count[v] += 1;
    }

    let init_rank = 1.0 / (n as f64);
    let mut ranks = vec![init_rank; n];

    for _ in 0..iterations.max(15) {
        let mut next = vec![(1.0 - damping) / (n as f64); n];
        let mut dangling_mass = 0.0;

        for u in 0..n {
            if out_weight_sum[u] <= f64::EPSILON {
                dangling_mass += ranks[u];
            } else {
                for &(v, w) in &outgoing[u] {
                    next[v] += damping * ranks[u] * (w / out_weight_sum[u]);
                }
            }
        }

        let dangling_share = damping * dangling_mass / (n as f64);
        for slot in &mut next {
            *slot += dangling_share;
        }
        ranks = next;
    }

    // Normalize PageRank via log-scaling + apply Tweepcred quality damping
    let max_pr = ranks.iter().copied().fold(f64::MIN, f64::max).max(1e-9);
    let min_pr = ranks.iter().copied().fold(f64::MAX, f64::min).max(1e-12);
    let denom = (max_pr.ln() - min_pr.ln()).abs().max(1e-6);

    let mut cred_scores = vec![0.15; n];
    for (idx, peer) in peers.iter().enumerate() {
        let norm_pr = if (max_pr - min_pr).abs() < 1e-12 {
            0.25
        } else {
            ((ranks[idx].max(1e-12).ln() - min_pr.ln()) / denom).clamp(0.02, 1.0)
        };

        let quality = peer_engagement_quality_factor(peer);
        // Graph authority, audience size and engagement health.
        cred_scores[idx] = (norm_pr * 0.5 + audience_prior(peer.member_count) * 0.3 + quality * 0.2) * quality.sqrt();
        cred_scores[idx] = cred_scores[idx].clamp(0.01, 1.0);
    }

    // High-authority canonical name index for impersonation scam detection
    let authorities: Vec<(usize, String)> = peers
        .iter()
        .enumerate()
        .filter(|(idx, p)| cred_scores[*idx] >= 0.50 && inbound_edge_count[*idx] >= 1 && p.member_count >= 1000)
        .map(|(idx, p)| (idx, strip_impersonation_suffix(&p.title)))
        .filter(|(_, core)| core.chars().count() >= 4)
        .collect();

    peers
        .iter()
        .enumerate()
        .map(|(idx, p)| {
            let my_core = strip_impersonation_suffix(&p.title);
            let mut scam_risk = false;

            if inbound_edge_count[idx] == 0 && cred_scores[idx] < 0.22 {
                // Only with real view data: unknown views (preview disabled) prove nothing.
                let suspicious_zombie_ratio = p.avg_views > 0.0
                    && p.member_count >= 3000
                    && (p.avg_views / p.member_count.max(1) as f64) < 0.015;

                let collides_with_authority = authorities.iter().any(|(auth_idx, auth_core)| {
                    *auth_idx != idx
                        && !my_core.is_empty()
                        && (my_core.contains(auth_core) || auth_core.contains(&my_core))
                });

                if collides_with_authority || (suspicious_zombie_ratio && has_scam_title_bait(&p.title)) {
                    scam_risk = true;
                }
            }

            let final_cred = if scam_risk {
                (cred_scores[idx] * 0.25).max(0.01)
            } else {
                cred_scores[idx]
            };

            PeerScoreOutput {
                peer_id: p.id,
                tgcred_score: final_cred,
                impersonation_risk: scam_risk,
            }
        })
        .collect()
}

/// 0 at 100 members, 0.5 at 10k, 0.75 at 100k, 1 at a million (log-scaled).
pub fn audience_prior(members: i32) -> f64 {
    (((members.max(0) as f64 + 1.0).log10() - 2.0) / 4.0).clamp(0.0, 1.0)
}

/// Chats run by one operator share a boilerplate description listing each other. Short or
/// empty descriptions prove nothing, so they get no fingerprint.
fn operator_fingerprint(about: &str) -> Option<String> {
    let norm: String = about.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    (norm.chars().count() >= 20).then_some(norm)
}

fn peer_engagement_quality_factor(peer: &TgPeer) -> f64 {
    if peer.member_count <= 0 {
        return 0.4;
    }
    if peer.peer_type == "group" || peer.peer_type == "forum" {
        let online_ratio = peer.online_count as f64 / peer.member_count as f64;
        if peer.member_count >= 5000 && online_ratio < 0.003 && peer.active_posters_ratio < 0.002 {
            return 0.18; // Zombie bot group
        }
        return (0.45 + online_ratio * 2.5 + peer.active_posters_ratio * 2.0).clamp(0.2, 1.0);
    }

    // Broadcast channel view-to-subscriber health ratio
    // No view data at all: the channel disables its t.me/s/ web preview (common for adult
    // channels with content protection), so views are unknown, not zero. Neutral, not
    // "bought followers".
    if peer.avg_views <= 0.0 {
        return 0.4;
    }
    let view_ratio = peer.avg_views / (peer.member_count as f64);
    if peer.member_count >= 5000 && view_ratio < 0.008 {
        0.15 // Bought dead followers
    } else if view_ratio > 4.0 && peer.member_count < 200 {
        0.35 // View-bot farm anomaly
    } else {
        (0.35 + (view_ratio * 2.2).min(0.65)).clamp(0.25, 1.0)
    }
}

fn strip_impersonation_suffix(title: &str) -> String {
    let mut s = crate::query::normalize_cjk(title);
    for noise in [
        "官方", "客服", "vip", "唯一", "认证", "带单", "福利群", "备用", "频道", "群", "【", "】",
        "[", "]", "(", ")", " ", "-", "_",
    ] {
        s = s.replace(noise, "");
    }
    s
}

fn has_scam_title_bait(title: &str) -> bool {
    let lower = title.to_lowercase();
    ["官方客服", "带单包赚", "稳赚回血", "内部vip", "担保客服"]
        .iter()
        .any(|k| lower.contains(k))
}

#[cfg(test)]
mod view_data_tests {
    use super::*;

    fn channel(members: i32, avg_views: f64) -> TgPeer {
        TgPeer {
            id: 1,
            username: None,
            invite_hash: None,
            peer_type: "channel".into(),
            title: "t".into(),
            about: String::new(),
            member_count: members,
            online_count: 0,
            avg_views,
            active_posters_ratio: 0.0,
            tgcred_score: 0.2,
            impersonation_risk: false,
            is_nsfw: false,
            simhash: 0,
            status: "active".into(),
            quality_score: 0.5,
            resident_account_id: None,
            last_crawled_msg_id: 0,
            last_message_at: None,
            updated_at: chrono::Utc::now(),
        }
    }

    fn edge(src: i64, dst: i64) -> GraphEdge {
        GraphEdge { src_peer_id: src, dst_peer_id: dst, edge_kind: sousou_core::EdgeKind::Link, weight: 0.5 }
    }

    #[test]
    fn a_self_promoting_network_does_not_outrank_a_large_channel() {
        // Three small groups with one boilerplate description listing each other (and
        // handles we never indexed) against a 110k channel nobody in the slice links to.
        let boiler = "#泰国头条 #东南亚 投搞联系: @sbsb 铂莱集团: @bolai 迪威集团: @diwei 麻豆传媒: @Madou 麻豆交流: @Mianfei 斯里兰卡: @xh123 亚太交流: @xh321";
        let mut peers = Vec::new();
        for (id, members) in [(1, 1462), (2, 1912), (3, 3013)] {
            let mut g = channel(members, 0.0);
            g.id = id;
            g.peer_type = "group".into();
            g.online_count = 20;
            g.about = boiler.into();
            peers.push(g);
        }
        let mut big = channel(110_552, 0.0);
        big.id = 4;
        big.about = "麻豆传媒国产AV首发 每日更新".into();
        peers.push(big);
        let mut edges = Vec::new();
        for a in 1..=3 {
            for b in 1..=3 {
                if a != b {
                    edges.push(edge(a, b));
                }
            }
            for unindexed in 100..105 {
                edges.push(edge(a, unindexed));
            }
        }
        let out = compute_tgcred_and_scam_risk(&peers, &edges, 30, 0.85);
        let cred = |id: i64| out.iter().find(|o| o.peer_id == id).unwrap().tgcred_score;
        for id in 1..=3 {
            assert!(cred(4) > cred(id), "large channel {} vs network group {id} {}", cred(4), cred(id));
        }
    }

    #[test]
    fn independent_endorsements_still_count() {
        let mut peers: Vec<TgPeer> = (1..=4)
            .map(|id| {
                let mut p = channel(5000, 0.0);
                p.id = id;
                p.about = format!("独立频道 {id} 的介绍文字，内容各不相同，用来区分运营方 #{id}");
                p
            })
            .collect();
        peers[3].about = "被多个频道转发推荐的原创频道，每天更新原创内容".into();
        let edges = vec![edge(1, 4), edge(2, 4), edge(3, 4)];
        let out = compute_tgcred_and_scam_risk(&peers, &edges, 30, 0.85);
        let cred = |id: i64| out.iter().find(|o| o.peer_id == id).unwrap().tgcred_score;
        assert!(cred(4) > cred(1) && cred(4) > cred(2), "{out:?}");
    }

    #[test]
    fn unknown_views_are_neutral_but_dead_followers_are_penalised() {
        let preview_disabled = peer_engagement_quality_factor(&channel(193_888, 0.0));
        let bought = peer_engagement_quality_factor(&channel(193_888, 300.0));
        let healthy = peer_engagement_quality_factor(&channel(193_888, 40_000.0));
        assert_eq!(preview_disabled, 0.4);
        assert!(bought < preview_disabled, "real but tiny views still look bought");
        assert!(healthy > preview_disabled);
    }
}
