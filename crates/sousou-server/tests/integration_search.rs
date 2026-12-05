use sousou_core::*;
use sousou_index::{seed::seed_demo_ecosystem, SearchEngine};
use sousou_storage::MemoryStorage;
use std::sync::Arc;

#[tokio::test]
async fn test_end_to_end_video_vertical_anti_bait_scam_and_monetization() {
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    seed_demo_ecosystem(&engine).await.unwrap();

    // 1. Search by unhyphenated lowercase code `ssni888` on FullAccess bot:
    //    - Genuine 2-hour 1080P subtitled direct video (`msg:2001:888`) MUST beat the 38s VIP bait clip (`msg:2002:44`)!
    //    - Mirror repost (`msg:2003:102`) with rewritten title MUST be folded into `msg:2001:888` via MediaContentHash!
    let video_resp = engine
        .search(SearchRequest {
            raw_query: "ssni888".into(),
            bot_profile: BotProfileMode::FullAccess,
            explain: true,
            ..Default::default()
        })
        .await
        .unwrap();

    assert!(!video_resp.hits.is_empty());
    let top_hit = &video_resp.hits[0];
    assert_eq!(top_hit.document.doc_id, "msg:2001:888");
    assert_eq!(
        top_hit.folded_similar_count, 1,
        "renamed mirror repost of identical video file must be folded"
    );

    // Ensure the 38s VIP lure clip received bait_clip_penalty and ranked lower
    let bait_hit = video_resp
        .hits
        .iter()
        .find(|h| h.document.doc_id == "msg:2002:44")
        .expect("bait clip should still exist below genuine full movie");
    assert!(bait_hit.breakdown.as_ref().unwrap().bait_clip_penalty > 0.30);
    assert!(top_hit.score > bait_hit.score);

    // 2. LongForm15m (`>15m`) quick filter must completely eliminate the 38s preview clip!
    let long_only = engine
        .search(SearchRequest {
            raw_query: "ssni888".into(),
            category_filter: Some(DocKind::Video),
            video_filter: VideoSubFilter::LongForm15m,
            bot_profile: BotProfileMode::FullAccess,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(long_only.hits.iter().all(|h| h.document.doc_id != "msg:2002:44"));

    // 3. Safe-iOS bot mode must shield explicit NSFW results to prevent Apple App Store restriction!
    let ios_safe_resp = engine
        .search(SearchRequest {
            raw_query: "ssni888".into(),
            bot_profile: BotProfileMode::SafeIos,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(ios_safe_resp.safe_ios_filtered_count >= 2);
    assert!(ios_safe_resp.hits.iter().all(|h| !h.document.is_nsfw));

    // 4. Web3 query: Genuine high-TGCred channel (`peer:1001`) beats 89k-zombie scam clone (`peer:1999`),
    //    scam clone carries `impersonation_warning = true`, AND Keyword Auction Top Ad fires!
    let web3_resp = engine
        .search(SearchRequest {
            raw_query: "Web3 链上阿尔法".into(),
            bot_profile: BotProfileMode::FullAccess,
            explain: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(web3_resp.top_ad.is_some(), "keyword auction top ad should match");
    let real_pos = web3_resp
        .hits
        .iter()
        .position(|h| h.document.peer_id == 1001)
        .unwrap();
    let scam_pos = web3_resp
        .hits
        .iter()
        .position(|h| h.document.peer_id == 1999)
        .unwrap();
    assert!(real_pos < scam_pos, "genuine TGCred authority must outrank zombie scam clone");
    assert!(web3_resp.hits[scam_pos].impersonation_warning);

    // 5. Group Owner Viral Flywheel + 1:1 Ad Balance Internal Swap
    storage
        .upsert_group_settings(&GroupSettings {
            chat_id: -100888,
            chat_title: "量化交流群".into(),
            chat_username: Some("quant_chat".into()),
            owner_tg_uid: 777_001,
            trigger_mode: "prefix".into(),
            auto_delete_secs: 60,
            allow_public_index: true,
            safe_mode: false,
        })
        .await
        .unwrap();

    let _ = engine
        .search(SearchRequest {
            raw_query: "Rust 量化".into(),
            tg_user_id: Some(999_002),
            source_group_id: Some(-100888),
            ..Default::default()
        })
        .await
        .unwrap();

    let owner_wallet = storage.get_wallet(777_001).await.unwrap();
    assert_eq!(owner_wallet.earning_balance_cents, 2);
    let swapped = storage.swap_earning_to_ad_balance(777_001, 2).await.unwrap();
    assert_eq!(swapped.earning_balance_cents, 0);
    assert_eq!(swapped.ad_balance_cents, 2);
}

#[tokio::test]
async fn unrelated_documents_are_not_padded_into_results() {
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    let mk_peer = |id: i64, uname: &str, title: &str, about: &str| TgPeer {
        id,
        username: Some(uname.into()),
        invite_hash: None,
        peer_type: "channel".into(),
        title: title.into(),
        about: about.into(),
        member_count: 50_000,
        online_count: 0,
        avg_views: 20_000.0,
        active_posters_ratio: 0.0,
        tgcred_score: 0.9, // high authority must not drag unrelated channels in
        impersonation_risk: false,
        is_nsfw: false,
        simhash: 0,
        status: "active".into(),
        quality_score: 0.5,
        resident_account_id: None,
        last_crawled_msg_id: 0,
        last_message_at: None,
        updated_at: chrono::Utc::now(),
    };
    engine.ingest_peer(mk_peer(-11, "madou_cn", "麻豆传媒国产首发", "每日更新麻豆国产剧情")).await.unwrap();
    engine.ingest_peer(mk_peer(-12, "vpn_help", "机场VPN使用教程", "Clash Verge 小火箭 配置教程")).await.unwrap();
    engine.ingest_peer(mk_peer(-13, "ton_cn", "Keeper 中文频道", "Tonkeeper 钱包 支付 新功能")).await.unwrap();
    engine.ingest_peer(mk_peer(-14, "chigua", "吃瓜娱乐新闻", "每天吃瓜 爆料 搞笑")).await.unwrap();

    let resp = engine
        .search(SearchRequest { raw_query: "麻豆".into(), bot_profile: BotProfileMode::FullAccess, ..Default::default() })
        .await
        .unwrap();
    let peers: Vec<i64> = resp.hits.iter().map(|h| h.document.peer_id).collect();
    assert!(peers.contains(&-11), "the matching channel is found: {peers:?}");
    assert!(peers.iter().all(|p| *p == -11), "nothing unrelated is padded in: {peers:?}");

    let none = engine
        .search(SearchRequest { raw_query: "完全不存在的词汇组合".into(), ..Default::default() })
        .await
        .unwrap();
    assert!(none.hits.is_empty(), "no match means no results, not filler");
}

#[tokio::test]
async fn a_small_group_stuffing_a_popular_name_ranks_below_the_real_channels() {
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    let mk = |id: i64, uname: &str, kind: &str, title: &str, about: &str, members: i32| TgPeer {
        id,
        username: Some(uname.into()),
        invite_hash: None,
        peer_type: kind.into(),
        title: title.into(),
        about: about.into(),
        member_count: members,
        online_count: if kind == "group" { 20 } else { 0 },
        avg_views: 0.0,
        active_posters_ratio: 0.0,
        tgcred_score: 0.2,
        impersonation_risk: false,
        is_nsfw: true,
        simhash: 0,
        status: "active".into(),
        quality_score: 0.5,
        resident_account_id: None,
        last_crawled_msg_id: 0,
        last_message_at: None,
        updated_at: chrono::Utc::now(),
    };
    // Production case: SE Asia chat groups whose shared description lists 麻豆 twice.
    let boiler = "#泰国头条 #东南亚 #柬埔寨 #菲律宾 投搞联系: @sbsb 铂莱集团: @bolai 麻豆传媒: @Madou 麻豆交流: @Mianfei 斯里兰卡: @xh123 亚太交流: @xh321 东南亚华人交流群";
    engine.ingest_peer(mk(-21, "xh123", "group", "麻豆斯里兰卡@xh123", boiler, 1462)).await.unwrap();
    engine.ingest_peer(mk(-22, "xh321", "group", "麻豆亚太城交流@xh321", boiler, 1912)).await.unwrap();
    engine.ingest_peer(mk(-23, "mdtv333", "channel", "麻豆传媒国产AV首发", "麻豆传媒 每日更新", 110_552)).await.unwrap();
    engine.ingest_peer(mk(-24, "md91", "channel", "麻豆91/国产AV剧情", "国产剧情 每日更新", 104_849)).await.unwrap();
    // TGCred as production computes it (the groups list each other).
    for (a, b) in [(-21, -22), (-22, -21)] {
        storage
            .record_graph_edge(&GraphEdge { src_peer_id: a, dst_peer_id: b, edge_kind: EdgeKind::Link, weight: 0.5 })
            .await
            .unwrap();
    }
    engine.recompute_tgcred_graph().await.unwrap();

    let resp = engine
        .search(SearchRequest { raw_query: "麻豆".into(), bot_profile: BotProfileMode::FullAccess, ..Default::default() })
        .await
        .unwrap();
    let order: Vec<i64> = resp.hits.iter().map(|h| h.document.peer_id).collect();
    let pos = |id: i64| order.iter().position(|p| *p == id).unwrap_or(usize::MAX);
    assert!(pos(-23) < pos(-21) && pos(-23) < pos(-22), "110k channel first: {order:?}");
    assert!(pos(-24) < pos(-21) && pos(-24) < pos(-22), "105k channel above the 1k groups: {order:?}");
}

#[tokio::test]
async fn a_small_channel_read_beyond_its_subscribers_outranks_a_big_one_with_bought_followers() {
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    let mk = |id: i64, uname: &str, title: &str, members: i32, avg_views: f64| TgPeer {
        id,
        username: Some(uname.into()),
        invite_hash: None,
        peer_type: "channel".into(),
        title: title.into(),
        about: "原创写文 每周更新".into(),
        member_count: members,
        online_count: 0,
        avg_views,
        active_posters_ratio: 0.0,
        tgcred_score: 0.2,
        quality_score: 0.5,
        impersonation_risk: false,
        is_nsfw: true,
        simhash: 0,
        status: "active".into(),
        resident_account_id: None,
        last_crawled_msg_id: 0,
        last_message_at: Some(chrono::Utc::now() - chrono::Duration::days(3)),
        updated_at: chrono::Utc::now(),
    };
    // Production case @ruofubaobaoaisese: 1.78k subscribers, ~3.7k views a post.
    // Same relevance (both titles match the query equally); only quality differs.
    engine.ingest_peer(mk(-31, "ruofu", "人妻 写文 小窝", 1780, 3696.0)).await.unwrap();
    // 54k subscribers, ~200 views a post: bought followers.
    engine.ingest_peer(mk(-32, "bigfake", "人妻 写文 合集", 54_000, 200.0)).await.unwrap();
    engine.recompute_tgcred_graph().await.unwrap();

    let q = |id: i64| {
        let s = storage.clone();
        async move { s.get_peer(id).await.unwrap().unwrap().quality_score }
    };
    assert!(q(-31).await > 0.65, "high quality: {}", q(-31).await);
    assert!(q(-32).await < 0.2, "invalid: {}", q(-32).await);
    let resp = engine
        .search(SearchRequest { raw_query: "人妻 写文".into(), bot_profile: BotProfileMode::FullAccess, ..Default::default() })
        .await
        .unwrap();
    let order: Vec<i64> = resp.hits.iter().map(|h| h.document.peer_id).collect();
    assert_eq!(order.first(), Some(&-31), "{order:?}");
}

#[tokio::test]
async fn the_same_query_follows_each_users_taste_for_adult_content() {
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    let mk = |id: i64, uname: &str, title: &str, adult: bool| TgPeer {
        id,
        username: Some(uname.into()),
        invite_hash: None,
        peer_type: "channel".into(),
        title: title.into(),
        about: "每日更新".into(),
        member_count: 50_000,
        online_count: 0,
        avg_views: 0.0,
        active_posters_ratio: 0.0,
        tgcred_score: 0.2,
        quality_score: 0.5,
        impersonation_risk: false,
        is_nsfw: adult,
        simhash: 0,
        status: "active".into(),
        resident_account_id: None,
        last_crawled_msg_id: 0,
        last_message_at: None,
        updated_at: chrono::Utc::now(),
    };
    // "国产" is a domestic-porn search for some and a domestic-tech search for others.
    engine.ingest_peer(mk(-41, "gc_av", "国产 精选 合集", true)).await.unwrap();
    engine.ingest_peer(mk(-42, "gc_tech", "国产 芯片 合集", false)).await.unwrap();
    let likes_adult = 1001;
    let avoids_adult = 1002;
    for _ in 0..20 {
        storage.record_adult_signal(likes_adult, true, 2).await.unwrap();
        storage.record_adult_signal(avoids_adult, false, 1).await.unwrap();
    }
    let top = |uid: Option<i64>| {
        let engine = engine.clone();
        async move {
            let resp = engine
                .search(SearchRequest { raw_query: "国产".into(), tg_user_id: uid, bot_profile: BotProfileMode::FullAccess, ..Default::default() })
                .await
                .unwrap();
            resp.hits.first().map(|h| h.document.peer_id)
        }
    };
    assert_eq!(top(Some(likes_adult)).await, Some(-41), "adult first for someone who seeks it");
    assert_eq!(top(Some(avoids_adult)).await, Some(-42), "tech first for someone who never does");
    // Learning from the query itself: an explicit adult search never pushes adult down.
    let resp = engine
        .search(SearchRequest { raw_query: "国产 精选".into(), tg_user_id: Some(avoids_adult), bot_profile: BotProfileMode::FullAccess, ..Default::default() })
        .await
        .unwrap();
    assert!(resp.hits.iter().any(|h| h.document.peer_id == -41), "still found when asked for");
}
