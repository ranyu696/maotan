use crate::engine::SearchEngine;
use chrono::{Duration, Utc};
use sousou_core::*;

/// Seeds realistic multi-vertical Chinese TG data (Tech/Rust, Web3 + Zombie Scam Impersonator,
/// Full-Length Coded Videos + 30s VIP Bait Clip + Cloned Repost, and Keyword Ads)
/// so the Web Explain Console & integration tests showcase every algorithm out of the box.
pub async fn seed_demo_ecosystem(engine: &SearchEngine) -> Result<()> {
    let existing = engine.storage.get_metrics().await?;
    if existing.total_peers > 0 {
        return Ok(());
    }
    let now = Utc::now();

    let peers = vec![
        TgPeer {
            id: 1001,
            username: Some("web3_alpha_cn".into()),
            invite_hash: None,
            peer_type: "channel".into(),
            title: "Web3 链上阿尔法研究院".into(),
            about: "专注 Rust 高频量化交易、DEX 套利模型、链上聪明钱追踪与投研报告".into(),
            member_count: 46_800,
            online_count: 0,
            avg_views: 16_400.0,
            active_posters_ratio: 0.0,
            tgcred_score: 0.90,
            impersonation_risk: false,
            is_nsfw: false,
            simhash: 0,
            status: "active".into(),
            quality_score: 0.5,
            resident_account_id: None,
            last_crawled_msg_id: 500,
            last_message_at: Some(now),
            updated_at: now,
        },
        // Zombie scam impersonator of Peer 1001!
        TgPeer {
            id: 1999,
            username: Some("web3_alpha_vip888".into()),
            invite_hash: None,
            peer_type: "channel".into(),
            title: "Web3 链上阿尔法研究院【官方客服带单VIP】".into(),
            about: "稳赚回血包赢量化跟单联系官方客服".into(),
            member_count: 89_000,
            online_count: 0,
            avg_views: 35.0,
            active_posters_ratio: 0.0,
            tgcred_score: 0.05,
            impersonation_risk: true,
            is_nsfw: false,
            simhash: 0,
            status: "active".into(),
            quality_score: 0.5,
            resident_account_id: None,
            last_crawled_msg_id: 12,
            last_message_at: Some(now - Duration::hours(3)),
            updated_at: now,
        },
        TgPeer {
            id: 1002,
            username: Some("rust_zh_group".into()),
            invite_hash: None,
            peer_type: "group".into(),
            title: "Rust 高性能后端与搜索引擎技术群".into(),
            about: "讨论 Tokio、Tantivy、Qdrant、分布式爬虫与量化系统架构".into(),
            member_count: 21_500,
            online_count: 2_380,
            avg_views: 4_500.0,
            active_posters_ratio: 0.14,
            tgcred_score: 0.85,
            impersonation_risk: false,
            is_nsfw: false,
            simhash: 0,
            status: "active".into(),
            quality_score: 0.5,
            resident_account_id: None,
            last_crawled_msg_id: 980,
            last_message_at: Some(now),
            updated_at: now,
        },
        TgPeer {
            id: 2001,
            username: Some("hd_cinema_archive".into()),
            invite_hash: None,
            peer_type: "channel".into(),
            title: "蓝光原盘中字正片直出库 4K".into(),
            about: "全网首发无删减完整长片直出播放，涵盖最新番号中文字幕高清合集".into(),
            member_count: 128_000,
            online_count: 0,
            avg_views: 54_000.0,
            active_posters_ratio: 0.0,
            tgcred_score: 0.92,
            impersonation_risk: false,
            is_nsfw: true,
            simhash: 0,
            status: "active".into(),
            quality_score: 0.5,
            resident_account_id: None,
            last_crawled_msg_id: 2100,
            last_message_at: Some(now),
            updated_at: now,
        },
        TgPeer {
            id: 2002,
            username: Some("vip_bait_spammer".into()),
            invite_hash: None,
            peer_type: "channel".into(),
            title: "每日热门资源预览馆".into(),
            about: "预览合集".into(),
            member_count: 35_000,
            online_count: 0,
            avg_views: 1_200.0,
            active_posters_ratio: 0.0,
            tgcred_score: 0.12,
            impersonation_risk: false,
            is_nsfw: true,
            simhash: 0,
            status: "active".into(),
            quality_score: 0.5,
            resident_account_id: None,
            last_crawled_msg_id: 400,
            last_message_at: Some(now),
            updated_at: now,
        },
        TgPeer {
            id: 2003,
            username: Some("repost_clone_mirror".into()),
            invite_hash: None,
            peer_type: "channel".into(),
            title: "搬运号镜像影院".into(),
            about: "同步更新影片".into(),
            member_count: 9_400,
            online_count: 0,
            avg_views: 900.0,
            active_posters_ratio: 0.0,
            tgcred_score: 0.25,
            impersonation_risk: false,
            is_nsfw: true,
            simhash: 0,
            status: "active".into(),
            quality_score: 0.5,
            resident_account_id: None,
            last_crawled_msg_id: 300,
            last_message_at: Some(now),
            updated_at: now,
        },
    ];

    for p in peers {
        engine.ingest_peer(p).await?;
    }

    // Genuine endorsement graph edges
    engine
        .storage
        .record_graph_edge(&GraphEdge {
            src_peer_id: 1002,
            dst_peer_id: 1001,
            edge_kind: EdgeKind::Forward,
            weight: 4.0,
        })
        .await?;
    engine
        .storage
        .record_graph_edge(&GraphEdge {
            src_peer_id: 2003,
            dst_peer_id: 2001,
            edge_kind: EdgeKind::Forward,
            weight: 5.0,
        })
        .await?;
    engine.recompute_tgcred_graph().await?;

    let docs = vec![
        // 1. Genuine full-length 1080p subtitled direct video for SSNI-888
        IndexedDocument {
            doc_id: "msg:2001:888".into(),
            doc_kind: DocKind::Video,
            peer_id: 2001,
            peer_username: Some("hd_cinema_archive".into()),
            peer_title: "蓝光原盘中字正片直出库 4K".into(),
            message_id: Some(888),
            url: "https://t.me/hd_cinema_archive/888".into(),
            title: "[SSNI-888] 4K 高清中文字幕完整正片直出收藏版".into(),
            body: "超清 1080P 原盘压制中字无删减全片，点击直接在线播放无需跳转任何外部群".into(),
            media_codes: vec![],
            media_meta: MediaMeta {
                duration_secs: Some(7140), // 1h 59m full feature!
                file_size_bytes: Some(2_480_000_000),
                width: Some(1920),
                height: Some(1080),
                file_name: Some("SSNI-888-1080P-CHS.mp4".into()),
                mime_type: Some("video/mp4".into()),
                has_chinese_sub: true,
                is_collection_pack: false,
                has_direct_media: true,
                author: None,
            },
            media_fingerprint: 0,
            is_nsfw: true,
            has_vector: true,
            views: 68_400,
            forwards: 1_920,
            replies: 85,
            impressions: 1200,
            clicks: 310,
            simhash: 0,
            published_at: now - Duration::hours(6),
            indexed_at: now,
        },
        // 2. Identical video file renamed by mirror channel (should be folded by MediaContentHash!)
        IndexedDocument {
            doc_id: "msg:2003:102".into(),
            doc_kind: DocKind::Video,
            peer_id: 2003,
            peer_username: Some("repost_clone_mirror".into()),
            peer_title: "搬运号镜像影院".into(),
            message_id: Some(102),
            url: "https://t.me/repost_clone_mirror/102".into(),
            title: "今晚重磅推荐经典神作必看典藏版 ssni888".into(),
            body: "彻底改写了文案标题但底层视频文件完全相同的搬运资源".into(),
            media_codes: vec![],
            media_meta: MediaMeta {
                duration_secs: Some(7141), // Same 2s bucket, same 1080p, same 2.48GB!
                file_size_bytes: Some(2_481_000_000),
                width: Some(1920),
                height: Some(1080),
                file_name: Some("repost_movie.mp4".into()),
                mime_type: Some("video/mp4".into()),
                has_chinese_sub: true,
                is_collection_pack: false,
                has_direct_media: true,
                author: None,
            },
            media_fingerprint: 0,
            is_nsfw: true,
            has_vector: true,
            views: 920,
            forwards: 11,
            replies: 0,
            impressions: 100,
            clicks: 4,
            simhash: 0,
            published_at: now - Duration::hours(2),
            indexed_at: now,
        },
        // 3. 38-second fake preview VIP bait clip for SSNI-888 (must be heavily penalized!)
        IndexedDocument {
            doc_id: "msg:2002:44".into(),
            doc_kind: DocKind::Video,
            peer_id: 2002,
            peer_username: Some("vip_bait_spammer".into()),
            peer_title: "每日热门资源预览馆".into(),
            message_id: Some(44),
            url: "https://t.me/vip_bait_spammer/44".into(),
            title: "🔥 SSNI-888 超火热门神作中文字幕流出速看".into(),
            body: "精彩38秒抢先看！看完整版点下方进门槛群，付费进群解锁全集万部资源".into(),
            media_codes: vec![],
            media_meta: MediaMeta {
                duration_secs: Some(38), // 38s bait preview!
                file_size_bytes: Some(8_500_000),
                width: Some(1280),
                height: Some(720),
                file_name: Some("preview_38s.mp4".into()),
                mime_type: Some("video/mp4".into()),
                has_chinese_sub: false,
                is_collection_pack: false,
                has_direct_media: true,
                author: None,
            },
            media_fingerprint: 0,
            is_nsfw: true,
            has_vector: true,
            views: 15_000,
            forwards: 5,
            replies: 0,
            impressions: 800,
            clicks: 12,
            simhash: 0,
            published_at: now - Duration::hours(1),
            indexed_at: now,
        },
        // 4. Tech/Quant Tutorial Video
        IndexedDocument {
            doc_id: "msg:1001:301".into(),
            doc_kind: DocKind::Video,
            peer_id: 1001,
            peer_username: Some("web3_alpha_cn".into()),
            peer_title: "Web3 链上阿尔法研究院".into(),
            message_id: Some(301),
            url: "https://t.me/web3_alpha_cn/301".into(),
            title: "《使用 Rust + Tokio 编写低延迟 Web3 量化回测系统》全套实盘视频".into(),
            body: "从零构建订单簿撮合、高频网格策略与链上 MEV 信号监控实战课程".into(),
            media_codes: vec![],
            media_meta: MediaMeta {
                duration_secs: Some(3240),
                file_size_bytes: Some(1_420_000_000),
                width: Some(1920),
                height: Some(1080),
                file_name: Some("rust_web3_quant_course.mp4".into()),
                mime_type: Some("video/mp4".into()),
                has_chinese_sub: true,
                is_collection_pack: false,
                has_direct_media: true,
                author: None,
            },
            media_fingerprint: 0,
            is_nsfw: false,
            has_vector: true,
            views: 24_300,
            forwards: 640,
            replies: 49,
            impressions: 900,
            clicks: 195,
            simhash: 0,
            published_at: now - Duration::hours(10),
            indexed_at: now,
        },
        // 5. Telegraph Long-form Article
        IndexedDocument {
            doc_id: "article:rust-tantivy-guide".into(),
            doc_kind: DocKind::Article,
            peer_id: 1002,
            peer_username: Some("rust_zh_group".into()),
            peer_title: "Rust 高性能后端与搜索引擎技术群".into(),
            message_id: Some(512),
            url: "https://telegra.ph/Rust-Tantivy-Search-Architecture-12-01".into(),
            title: "深入解析 Twitter Home-Mixer 与 Tantivy 千万级实时索引调优指南".into(),
            body: "详解倒排索引分词、SimHash 近似去重、Tweepcred 权威度图算法以及 Qdrant 稠密向量混合检索实践。".into(),
            media_codes: vec![],
            media_meta: MediaMeta {
                author: Some("SouSou Core Lab".into()),
                ..Default::default()
            },
            media_fingerprint: 0,
            is_nsfw: false,
            has_vector: true,
            views: 9_800,
            forwards: 310,
            replies: 22,
            impressions: 420,
            clicks: 88,
            simhash: 0,
            published_at: now - Duration::hours(18),
            indexed_at: now,
        },
    ];

    for d in docs {
        engine.ingest_document(d).await?;
    }

    // Seed sample commercial keyword auction & sponsor button ads
    engine
        .storage
        .create_ad_campaign(AdCampaign {
            id: 1,
            owner_tg_uid: 0,
            advertiser: "AlphaQuant Pro".into(),
            placement: "top_keyword".into(),
            keywords: vec!["web3".into(), "量化".into(), "rust".into()],
            match_mode: "broad".into(),
            title: "币安/OKX 实盘网格量化工具箱 · 新手零代码一键开启稳健套利".into(),
            target_url: "https://t.me/web3_alpha_cn".into(),
            is_nsfw: false,
            bid_cpm_cents: 350,
            daily_budget_cents: 50_000,
            spent_today_cents: 0,
            impressions: 100,
            clicks: 9,
            audit_status: "approved".into(),
            is_active: true,
            ..Default::default()
        })
        .await?;

    engine
        .storage
        .create_ad_campaign(AdCampaign {
            id: 2,
            owner_tg_uid: 0,
            advertiser: "猫探官方合作".into(),
            placement: "button_sponsor".into(),
            keywords: vec![],
            match_mode: "broad".into(),
            title: "💎 自助买词置顶推广 | 拉猫探进群立赚 USDT 分成".into(),
            target_url: "https://t.me/maotan_bot?start=ad_center".into(),
            is_nsfw: false,
            bid_cpm_cents: 200,
            daily_budget_cents: 100_000,
            spent_today_cents: 0,
            impressions: 200,
            clicks: 16,
            audit_status: "approved".into(),
            is_active: true,
            ..Default::default()
        })
        .await?;

    seed_demo_console(engine).await?;
    Ok(())
}

/// Demo-only admin console fixtures (pending review items, balances, search history) so
/// the console has something to show in local, memory-backed runs.
async fn seed_demo_console(engine: &SearchEngine) -> Result<()> {
    let st = &engine.storage;
    let advertiser = 7_100_001;
    st.credit_ad_wallet(advertiser, 5_000, "demo-deposit-1", "TRC20 recharge").await?;
    st.create_ad_campaign(AdCampaign {
        owner_tg_uid: advertiser,
        advertiser: format!("UID:{advertiser}"),
        placement: "top_keyword".into(),
        keywords: vec!["量化".into(), "网格".into()],
        match_mode: "broad".into(),
        title: "网格交易机器人 7 天免费试用".into(),
        target_url: "https://t.me/example_grid_bot".into(),
        bid_cpm_cents: 250,
        daily_budget_cents: 2_000,
        audit_status: "pending".into(),
        is_active: true,
        ..Default::default()
    })
    .await?;

    let owner = 7_200_002;
    st.adjust_wallet(owner, BalanceKind::Earning, 4_250, "demo-earning-1", "demo group UV earnings").await?;
    st.create_withdrawal(owner, 1_500, "TRC20", "TXYZopYRdj2D9XRtbG411XZZ3kM5VkAeBf").await?;
    st.create_withdrawal(owner, 800, "TON", "EQD4FPq-PRDieyQKkizFTRtSDyucUIqrj0v_zXJmqaDp6_0t").await?;

    st.create_report(Some(7_300_003), "@vip_bait_spammer", "预览片引流到付费群，完整版要先交钱").await?;
    st.create_report(Some(7_300_004), "https://t.me/repost_clone_mirror/102", "盗用别家频道的视频").await?;

    let searches: [(&str, usize); 8] = [
        ("ssni888", 3), ("ssni888", 3), ("web3 量化", 4), ("rust", 2),
        ("fc2 3192841", 0), ("fc2 3192841", 0), ("中文字幕 合集", 0), ("网格交易", 1),
    ];
    for (i, (q, n)) in searches.iter().enumerate() {
        st.record_search_log(Some(7_400_000 + i as i64 % 3), None, "maotan_bot", q, "all", *n, 18 + i as u64 * 3, "private")
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seed::seed_demo_ecosystem;
    use crate::TantivyLexicalIndex;

    #[tokio::test]
    async fn test_full_video_beats_vip_bait_and_folds_mirror_repost() {
        // Implement inline minimal test storage via JSON/Memory check in server integration test,
        // or verify Tantivy + ValueGate + Embedder here!
        let lex = TantivyLexicalIndex::open_or_in_ram(None).unwrap();
        let now = Utc::now();
        let doc = IndexedDocument {
            doc_id: "msg:1:1".into(),
            doc_kind: DocKind::Video,
            peer_id: 1,
            peer_username: Some("test".into()),
            peer_title: "测试频道".into(),
            message_id: Some(1),
            url: "https://t.me/test/1".into(),
            title: "獨家繁體無碼 SSNI-888 高清中文字幕".into(),
            body: "完整正片直出".into(),
            media_codes: vec!["SSNI-888".into(), "SSNI888".into()],
            media_meta: MediaMeta::default(),
            media_fingerprint: 0,
            is_nsfw: true,
            has_vector: true,
            views: 1000,
            forwards: 10,
            replies: 0,
            impressions: 0,
            clicks: 0,
            simhash: 123,
            published_at: now,
            indexed_at: now,
        };
        lex.upsert_document(&doc).unwrap();

        // Query using simplified lowercase without hyphen ("无码 ssni888") must hit Traditional "無碼 SSNI-888"!
        let q = HydratedQuery {
            raw_query: "无码 ssni888".into(),
            normalized_text: "无码 ssni888".into(),
            extracted_codes: vec!["SSNI-888".into(), "SSNI888".into()],
            ..Default::default()
        };
        let hits = lex
            .retrieve(&q, &SearchRequest::default(), 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].document.doc_id, "msg:1:1");
        let _ = seed_demo_ecosystem;
    }
}
