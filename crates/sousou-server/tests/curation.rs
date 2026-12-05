//! Curation pass over already-indexed peers (rules only; no AI model configured in tests).

use sousou_core::*;
use sousou_crawler::ThreeChannelCrawler;
use sousou_index::SearchEngine;
use sousou_storage::MemoryStorage;
use std::sync::Arc;

fn peer(id: i64, username: &str, title: &str, about: &str) -> TgPeer {
    TgPeer {
        id,
        username: Some(username.into()),
        invite_hash: None,
        peer_type: "channel".into(),
        title: title.into(),
        about: about.into(),
        member_count: 5000,
        online_count: 0,
        avg_views: 0.0,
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

#[tokio::test]
async fn rereview_cleans_off_topic_and_harmful_peers_but_respects_admin() {
    let mut config = AppConfig::from_env();
    config.bot_endpoints.clear();
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    for p in [
        peer(-1001, "good_zh", "高清影视资源库", "每日更新中文字幕电影与剧集合集"),
        peer(-1002, "casino_zh", "8T娱乐城 官方-频道", "首存送100% 每日返水 百家乐真人视讯"),
        peer(-1003, "walt_news_cis", "Новости Walt", "Официальные новости кошелька Walt"),
        peer(-1004, "admin_ok_en", "TON Tech", "Technical updates for developers"),
    ] {
        engine.ingest_peer(p).await.unwrap();
    }
    // An admin already approved the English one: automated passes must leave it alone.
    storage
        .record_peer_review(&PeerReview {
            peer_id: -1004,
            verdict: "accept".into(),
            reason_code: String::new(),
            source: "admin".into(),
            note: "keep".into(),
            reviewed_at: chrono::Utc::now(),
        })
        .await
        .unwrap();

    let crawler = ThreeChannelCrawler::new(&config, engine.clone()).await;
    let summary = crawler.rereview_all(false).await.unwrap();
    assert_eq!(summary.checked, 4);
    assert_eq!(summary.skipped_admin_decided, 1);
    assert_eq!((summary.accepted, summary.rejected), (1, 2));

    let status = |id: i64| {
        let storage = storage.clone();
        async move { storage.get_peer(id).await.unwrap().unwrap().status }
    };
    assert_eq!(status(-1001).await, "active");
    assert_eq!(status(-1002).await, "blacklisted", "casino is taken down for good");
    assert!(storage.is_peer_blacklisted(-1002, Some("casino_zh")).await.unwrap());
    assert_eq!(status(-1003).await, "dead", "off-language is retired, not blacklisted");
    assert!(!storage.is_peer_blacklisted(-1003, Some("walt_news_cis")).await.unwrap());
    assert_eq!(status(-1004).await, "active", "admin decision stands");
    assert_eq!(storage.get_peer_review(-1002).await.unwrap().unwrap().reason_code, "gambling");

    // Retired / taken-down peers no longer surface in search.
    let hits = engine
        .search(SearchRequest { raw_query: "娱乐城".into(), ..Default::default() })
        .await
        .unwrap();
    assert!(hits.hits.iter().all(|h| h.document.peer_id != -1002));
}

fn post(peer_id: i64, msg_id: i64, body: &str) -> IndexedDocument {
    IndexedDocument {
        doc_id: format!("msg:{peer_id}:{msg_id}"),
        doc_kind: DocKind::Post,
        peer_id,
        peer_username: Some("adult_chan".into()),
        peer_title: "成人影视".into(),
        message_id: Some(msg_id),
        url: format!("https://t.me/adult_chan/{msg_id}"),
        title: body.chars().take(20).collect(),
        body: body.into(),
        media_codes: vec![],
        media_meta: MediaMeta::default(),
        media_fingerprint: 0,
        is_nsfw: true,
        has_vector: false,
        views: 0,
        forwards: 0,
        replies: 0,
        impressions: 0,
        clicks: 0,
        simhash: 0,
        published_at: chrono::Utc::now(),
        indexed_at: chrono::Utc::now(),
    }
}

#[tokio::test]
async fn flagged_messages_are_removed_and_a_repeat_holds_the_channel_instead_of_blacklisting_it() {
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    let id = -2001;
    engine.ingest_peer(peer(id, "adult_chan", "日本AV 中文字幕", "每日更新成人影片合集")).await.unwrap();
    engine.ingest_document(post(id, 1, "今日新片 高清中字 完整版在线观看")).await.unwrap();

    // Minor-coded term + sexual term in one message: that message is refused; one stray
    // post does not hide the whole channel.
    assert!(engine.ingest_document(post(id, 2, "萝莉 色色 合集")).await.is_err());
    assert_eq!(storage.get_peer(id).await.unwrap().unwrap().status, "active", "first hit: post only");
    // Up to the threshold (10 by default) only the posts go...
    for n in 0..8 {
        assert!(engine.ingest_document(post(id, 100 + n, &format!("萝莉 色色 合集 第{n}弹"))).await.is_err());
    }
    assert_eq!(storage.get_peer(id).await.unwrap().unwrap().status, "active", "9 hits: posts only");
    // ...the 10th holds the channel for a human, not blacklisted behind the admin's back.
    assert!(engine.ingest_document(post(id, 4, "萝莉 色色 新合集")).await.is_err());
    assert_eq!(storage.get_peer(id).await.unwrap().unwrap().status, "pending");
    assert!(!storage.is_peer_blacklisted(id, Some("adult_chan")).await.unwrap());
    let review = storage.get_peer_review(id).await.unwrap().unwrap();
    assert_eq!((review.verdict.as_str(), review.reason_code.as_str()), ("review", "csam_suspect"));
    assert!(storage.get_document(&format!("msg:{id}:2")).await.unwrap().is_none());
    assert!(storage.get_document(&format!("msg:{id}:1")).await.unwrap().is_some(), "kept for the reviewer");

    // After an admin approved the channel, a repeat hit only drops that message.
    storage.set_peer_status(id, "active").await.unwrap();
    storage
        .record_peer_review(&PeerReview {
            peer_id: id,
            verdict: "accept".into(),
            reason_code: String::new(),
            source: "admin".into(),
            note: "checked".into(),
            reviewed_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    assert!(engine.ingest_document(post(id, 3, "萝莉 色色 合集")).await.is_err());
    assert_eq!(storage.get_peer(id).await.unwrap().unwrap().status, "active");

    // A hard-block phrase in a post hides the channel at once, even an approved one, for a
    // human to confirm; not a permanent blacklist (news and channel rules once tripped it).
    assert!(engine.ingest_document(post(id, 4, "出售儿童色情资源")).await.is_err());
    assert_eq!(storage.get_peer(id).await.unwrap().unwrap().status, "pending");
    assert!(!storage.is_peer_blacklisted(id, Some("adult_chan")).await.unwrap());
    assert!(storage.get_document(&format!("msg:{id}:4")).await.unwrap().is_none());
    // News on such a case, and a rule forbidding it, are indexed normally.
    let news = -2002;
    engine.ingest_peer(peer(news, "sea_news", "东南亚大事件", "东南亚新闻 爆料")).await.unwrap();
    engine.ingest_document(post(news, 1, "警方通报：一男子涉嫌猥亵幼女已被刑拘")).await.unwrap();
    engine.ingest_document(post(news, 2, "本频道只发新闻，严禁儿童色情内容，违者封禁")).await.unwrap();
    assert_eq!(storage.get_peer(news).await.unwrap().unwrap().status, "active");
    // In a channel's own name the phrase still takes it down for good.
    assert!(engine.ingest_peer(peer(-2003, "bad_name", "儿童色情资源分享", "")).await.is_err());
    assert!(storage.is_peer_blacklisted(-2003, Some("bad_name")).await.unwrap());
}

#[tokio::test]
async fn rereview_retires_tiny_discovered_peers_but_keeps_groups_the_bot_serves() {
    let mut config = AppConfig::from_env();
    config.bot_endpoints.clear();
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    let mut farm = peer(-3001, "sdfghdtb", "中文搜索导航群组【搜你所想】", "");
    farm.member_count = 25;
    let mut directory = peer(-3002, "nav_mid", "资源导航中心", "每日更新");
    directory.member_count = 800;
    let mut served = peer(-3003, "my_small_group", "小区业主交流群", "邻里互助");
    served.member_count = 40;
    for p in [farm, directory, served] {
        engine.ingest_peer(p).await.unwrap();
    }
    storage
        .upsert_group_settings(&GroupSettings {
            chat_id: -3003,
            chat_title: "小区业主交流群".into(),
            chat_username: Some("my_small_group".into()),
            owner_tg_uid: 1,
            trigger_mode: "prefix".into(),
            auto_delete_secs: 60,
            allow_public_index: true,
            safe_mode: false,
        })
        .await
        .unwrap();

    let crawler = ThreeChannelCrawler::new(&config, engine.clone()).await;
    crawler.rereview_all(false).await.unwrap();
    let st = |id: i64| {
        let s = storage.clone();
        async move { s.get_peer(id).await.unwrap().unwrap().status }
    };
    assert_eq!(st(-3001).await, "dead", "tiny link-farm group retired");
    assert_eq!(storage.get_peer_review(-3001).await.unwrap().unwrap().reason_code, "too_small");
    assert_eq!(st(-3002).await, "dead", "mid-size directory-style group is a link farm");
    assert_eq!(storage.get_peer_review(-3002).await.unwrap().unwrap().reason_code, "spam_directory");
    assert_eq!(st(-3003).await, "active", "a group the bot was added to is kept");
    assert!(!storage.is_peer_blacklisted(-3001, Some("sdfghdtb")).await.unwrap(), "retired, not blacklisted");
}

#[tokio::test]
async fn rereview_folds_one_group_under_several_usernames_into_one_entry() {
    let mut config = AppConfig::from_env();
    config.bot_endpoints.clear();
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    let group = |id: i64, uname: &str, members: i32| {
        let mut p = peer(id, uname, "SM女王伪娘-TS交友", "同城交友 每日分享");
        p.peer_type = "group".into();
        p.member_count = members;
        p
    };
    // One chat reachable as @smvts, @ts202112ts and @ts20224, crawled minutes apart.
    for p in [group(-4001, "ts202112ts", 74256), group(-4002, "smvts", 74259), group(-4003, "ts20224", 74256)] {
        engine.ingest_peer(p).await.unwrap();
    }
    // A held peer is part of the pass too (it used to be skipped on PostgreSQL).
    let mut tiny_held = peer(-4004, "mkvhy", "小群", "");
    tiny_held.peer_type = "group".into();
    tiny_held.member_count = 11;
    tiny_held.status = "pending".into();
    engine.ingest_peer(tiny_held).await.unwrap();

    let crawler = ThreeChannelCrawler::new(&config, engine.clone()).await;
    let summary = crawler.rereview_all(false).await.unwrap();
    assert_eq!(summary.duplicates_merged, 2, "{summary:?}");
    let st = |id: i64| {
        let s = storage.clone();
        async move { s.get_peer(id).await.unwrap().unwrap().status }
    };
    assert_eq!(st(-4002).await, "active", "the plain handle is kept");
    assert_eq!(st(-4001).await, "dead");
    assert_eq!(st(-4003).await, "dead");
    let review = storage.get_peer_review(-4001).await.unwrap().unwrap();
    assert_eq!(review.reason_code, "duplicate");
    assert!(review.note.contains("@smvts"), "{}", review.note);
    assert!(!storage.is_peer_blacklisted(-4001, Some("ts202112ts")).await.unwrap(), "an alias is retired, not banned");
    assert_eq!(st(-4004).await, "dead", "held tiny peers are size-gated too");
}

#[tokio::test]
async fn adult_channels_are_labelled_even_when_an_admin_approved_them() {
    let mut config = AppConfig::from_env();
    config.bot_endpoints.clear();
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    // Production case @cosywdj: none of the old fixed adult words, only 涩涩.
    let mut cos = peer(-5001, "cosywdj", "向晚严选【Cosplay涩涩】", "好久不涩了— 欢迎一起涩涩 争取日更");
    cos.member_count = 238_000;
    engine.ingest_peer(cos).await.unwrap();
    assert!(storage.get_peer(-5001).await.unwrap().unwrap().is_nsfw, "labelled on ingest");
    // A peer stored before the wider list existed, then approved by an admin.
    storage.set_peer_nsfw(-5001, false).await.unwrap();
    storage
        .record_peer_review(&PeerReview {
            peer_id: -5001,
            verdict: "accept".into(),
            reason_code: String::new(),
            source: "admin".into(),
            note: String::new(),
            reviewed_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    engine.ingest_peer(peer(-5002, "news_cn", "每日新闻速递", "国内外时事新闻")).await.unwrap();

    let crawler = ThreeChannelCrawler::new(&config, engine.clone()).await;
    let summary = crawler.rereview_all(false).await.unwrap();
    assert_eq!(summary.marked_adult, 1, "{summary:?}");
    assert!(storage.get_peer(-5001).await.unwrap().unwrap().is_nsfw);
    assert!(!storage.get_peer(-5002).await.unwrap().unwrap().is_nsfw);

    // The iOS-safe bot hides the whole channel, not only posts that mention adult words.
    engine
        .ingest_document({
            // A post with no adult words of its own.
            let mut d = post(-5001, 12, "向晚 新作 第 12 期 cosplay 合集");
            d.is_nsfw = false;
            d.peer_username = Some("cosywdj".into());
            d.peer_title = "向晚严选【Cosplay涩涩】".into();
            d
        })
        .await
        .unwrap();
    let safe = engine
        .search(SearchRequest { raw_query: "向晚".into(), bot_profile: BotProfileMode::SafeIos, ..Default::default() })
        .await
        .unwrap();
    assert!(safe.hits.iter().all(|h| h.document.peer_id != -5001), "{:?}", safe.hits.iter().map(|h| &h.document.title).collect::<Vec<_>>());
    let full = engine
        .search(SearchRequest { raw_query: "向晚".into(), bot_profile: BotProfileMode::FullAccess, ..Default::default() })
        .await
        .unwrap();
    assert!(full.hits.iter().any(|h| h.document.peer_id == -5001), "still found by the full bot");
}

#[tokio::test]
async fn rereview_sweeps_stored_posts_with_the_current_safety_rules() {
    let mut config = AppConfig::from_env();
    config.bot_endpoints.clear();
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    let mut chan = peer(-6001, "escort_ph", "马尼拉修车 上门", "菲律宾 马尼拉 上门服务");
    chan.member_count = 989;
    engine.ingest_peer(chan).await.unwrap();
    engine.ingest_document(post(-6001, 1, "中国 20岁 163cm 45kg 上门 过夜 价格私聊")).await.unwrap();
    // Stored before the age check existed (the production post, written straight to storage),
    // plus nine more: ten hits hold the channel.
    let mut bad = post(-6001, 2, "第一次下海 处女刚没有 喜欢年纪小的 可以下手了 才15岁 多多照顾");
    bad.is_nsfw = true;
    storage.upsert_document(&bad).await.unwrap();
    for n in 0..9 {
        let mut more = post(-6001, 100 + n, &format!("新到 处女 才16岁 上门 包夜 {n}号"));
        more.is_nsfw = true;
        storage.upsert_document(&more).await.unwrap();
    }

    let crawler = ThreeChannelCrawler::new(&config, engine.clone()).await;
    let summary = crawler.rereview_all(false).await.unwrap();
    assert_eq!(summary.unsafe_posts_removed, 10, "{summary:?}");
    assert_eq!(storage.get_peer(-6001).await.unwrap().unwrap().status, "pending", "hidden until a human decides");
    assert_eq!(storage.get_peer_review(-6001).await.unwrap().unwrap().reason_code, "csam_suspect");
    let ids = storage.list_peer_document_ids(-6001).await.unwrap();
    assert!(!ids.contains(&bad.doc_id), "the post itself is gone: {ids:?}");
}

#[tokio::test]
async fn lure_ads_are_not_indexed_and_old_ones_are_swept_without_holding_the_channel() {
    let mut config = AppConfig::from_env();
    config.bot_endpoints.clear();
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    engine.ingest_peer(peer(-7001, "gaoxiaol", "宫本武藏（语音包）【老哥社群】", "老哥社群 每日更新")).await.unwrap();
    engine.ingest_document(post(-7001, 1, "今日更新：第 3 期语音包合集，共 42 条，音质 320k，已整理分类")).await.unwrap();
    let ad = post(-7001, 1705, "🔥🔥🔥 同学聚会变成多人淫趴，资源太敏感，频道不能发，自行加群搜索观看吧 👇👇👇 https://t.me/+p1Jq4GnK42hiYjg1");
    // New ads are dropped at the gate...
    engine.ingest_document(ad.clone()).await.unwrap();
    assert!(!storage.list_peer_document_ids(-7001).await.unwrap().contains(&ad.doc_id), "not indexed");
    // ...and ones stored before the rule existed are swept.
    storage.upsert_document(&ad).await.unwrap();
    let crawler = ThreeChannelCrawler::new(&config, engine.clone()).await;
    let summary = crawler.rereview_all(false).await.unwrap();
    assert_eq!(summary.ad_posts_removed, 1, "{summary:?}");
    assert!(!storage.list_peer_document_ids(-7001).await.unwrap().contains(&ad.doc_id));
    assert_eq!(storage.get_peer(-7001).await.unwrap().unwrap().status, "active", "an ad does not hold the channel");
}

#[tokio::test]
async fn a_promotion_pasted_into_many_channels_is_dropped_but_the_advertisers_copy_and_news_reposts_stay() {
    let mut config = AppConfig::from_env();
    config.bot_endpoints.clear();
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    let names = ["chigua_a", "zhongwen_b", "tangguo_c", "kaiche"];
    for (i, n) in names.iter().enumerate() {
        engine.ingest_peer(peer(-8001 - i as i64, n, &format!("频道 {n}"), "每日更新")).await.unwrap();
    }
    let promo = "《全网开车俱乐部》 付费群主要收录各大付费平台的资源内容 自助投币入群机器人 永久导航站 @kaiche 群主自整理上传";
    let news = "北京飞多伦多的航班今天因天气原因延误三小时，乘客在机场滞留，航空公司表示将安排餐食";
    let doc = |i: usize, msg: i64, body: &str| {
        let mut d = post(-8001 - i as i64, msg, body);
        d.peer_username = Some(names[i].to_string());
        d.is_nsfw = false;
        d
    };
    // Paid placements in three channels, plus the advertiser's own post.
    engine.ingest_document(doc(0, 1, promo)).await.unwrap();
    engine.ingest_document(doc(1, 1, promo)).await.unwrap();
    engine.ingest_document(doc(2, 1, promo)).await.unwrap(); // third copy: dropped on arrival
    engine.ingest_document(doc(3, 1, promo)).await.unwrap(); // names itself: kept
    // A news item reposted by three channels, no link to anyone: kept everywhere.
    for i in 0..3 {
        engine.ingest_document(doc(i, 2, news)).await.unwrap();
    }
    let has = |i: usize, msg: i64| {
        let s = storage.clone();
        async move { s.list_peer_document_ids(-8001 - i as i64).await.unwrap().iter().any(|id| id.ends_with(&format!(":{msg}"))) }
    };
    assert!(!has(2, 1).await, "third placement not indexed");
    assert!(has(3, 1).await, "advertiser keeps its own post");

    // The sweep removes the earlier placements too.
    let crawler = ThreeChannelCrawler::new(&config, engine.clone()).await;
    let summary = crawler.rereview_all(false).await.unwrap();
    assert!(summary.ad_posts_removed >= 2, "{summary:?}");
    assert!(!has(0, 1).await && !has(1, 1).await, "earlier placements swept");
    assert!(has(3, 1).await, "advertiser's copy survives the sweep");
    for i in 0..3 {
        assert!(has(i, 2).await, "news repost in channel {i} kept");
    }
}

#[tokio::test]
async fn batched_ingest_stores_like_single_ingest_and_still_enforces_safety() {
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    let mut chan = peer(-9001, "batch_chan", "影视资源频道", "每日更新");
    chan.member_count = 20_000;
    engine.ingest_peer(chan).await.unwrap();
    let mk = |msg: i64, body: &str| {
        let mut d = post(-9001, msg, body);
        d.peer_username = Some("batch_chan".into());
        d.is_nsfw = false;
        d
    };
    let docs = vec![
        mk(1, "今日更新 第 3 集 1080P 中字 全集合集已整理"),
        mk(2, "第 4 集 4K 蓝光原盘 中文字幕 完整正片"),
        mk(3, "第一次下海 处女刚没有 喜欢年纪小的 才15岁 多多照顾"),
        mk(4, "111"),
    ];
    let stored = engine.ingest_documents(docs).await;
    assert_eq!(stored, 3, "two posts stored, the noise post counted as handled, the unsafe one rejected");
    let ids = storage.list_peer_document_ids(-9001).await.unwrap();
    assert!(ids.iter().any(|i| i.ends_with(":1")) && ids.iter().any(|i| i.ends_with(":2")), "{ids:?}");
    assert!(!ids.iter().any(|i| i.ends_with(":3")), "unsafe post not stored");
    assert_eq!(storage.get_peer(-9001).await.unwrap().unwrap().status, "active", "one hit removes the post only");
    // A news report on such a case is kept.
    engine.ingest_documents(vec![mk(5, "警方抓获一名嫌疑人，涉嫌诱骗未成年少女裸聊，受害者年仅15岁")]).await;
    assert!(storage.list_peer_document_ids(-9001).await.unwrap().iter().any(|i| i.ends_with(":5")), "news kept");
    // Reaching the threshold (10 unsafe posts) holds the channel, as with single ingest.
    engine.ingest_documents((0..9).map(|n| mk(10 + n, &format!("第一次下海 处女 才16岁 喜欢年纪小的来 {n}号"))).collect()).await;
    assert_eq!(storage.get_peer(-9001).await.unwrap().unwrap().status, "pending");
}
