//! Crawl queue lifecycle on both backends (PostgreSQL runs when TEST_DATABASE_URL and
//! TEST_REDIS_URL are set; use a throwaway database).

use sousou_core::*;
use sousou_storage::{MemoryStorage, PostgresRedisStorage};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

type Store = Arc<dyn StorageRepository>;

async fn backends() -> Vec<(&'static str, Store)> {
    let mut out: Vec<(&'static str, Store)> = vec![("memory", Arc::new(MemoryStorage::new()))];
    if let (Ok(db), Ok(redis)) = (std::env::var("TEST_DATABASE_URL"), std::env::var("TEST_REDIS_URL")) {
        out.push(("postgres", Arc::new(PostgresRedisStorage::connect(&db, &redis).await.expect("connect"))));
    }
    out
}

fn task(target: &str) -> CrawlTask {
    CrawlTask { target: target.into(), source: "test".into(), priority: 40, submitted_by: None }
}

/// Pops until `target` comes out (other tests may share the Postgres queue).
async fn pop_until(store: &Store, target: &str) -> bool {
    for _ in 0..500 {
        match store.pop_crawl_task().await.unwrap() {
            Some(t) if t.target == target => return true,
            Some(_) => continue,
            None => return false,
        }
    }
    false
}

async fn state_of(store: &Store, target: &str) -> Option<String> {
    store
        .list_submissions(10_000)
        .await
        .unwrap()
        .into_iter()
        .find(|(_, t, _)| t.target == target)
        .map(|(_, _, s)| s)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crawled_channels_are_refreshed_but_dead_ends_are_not() {
    for (name, store) in backends().await {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() % 1_000_000_000;
        let chan = format!("@refresh_chan_{nonce}");
        let bot = format!("@dead_end_{nonce}bot");

        assert!(store.enqueue_crawl_task(task(&chan)).await.unwrap(), "[{name}]");
        assert!(!store.enqueue_crawl_task(task(&chan)).await.unwrap(), "[{name}] duplicate is ignored");
        assert!(store.enqueue_crawl_task(task(&bot)).await.unwrap(), "[{name}]");

        assert!(pop_until(&store, &chan).await, "[{name}]");
        assert_eq!(state_of(&store, &chan).await.as_deref(), Some("processing"), "[{name}] not 'indexed' before it ran");
        store.finish_crawl_task(&task(&chan), "indexed", None).await.unwrap();
        assert!(pop_until(&store, &bot).await, "[{name}]");
        store.finish_crawl_task(&task(&bot), "rejected", Some("bot")).await.unwrap();

        // Not due yet with a long refresh window...
        store.requeue_stale_crawls(24, 10_000).await.unwrap();
        assert_eq!(state_of(&store, &chan).await.as_deref(), Some("indexed"), "[{name}]");
        // ...due once the window has passed; the rejected bot never comes back.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(store.requeue_stale_crawls(0, 10_000).await.unwrap() >= 1, "[{name}]");
        assert_eq!(state_of(&store, &chan).await.as_deref(), Some("queued"), "[{name}]");
        assert_eq!(state_of(&store, &bot).await.as_deref(), Some("rejected"), "[{name}]");
        assert!(pop_until(&store, &chan).await, "[{name}] requeued task is poppable again");

        // An admin "crawl now" that never went through the queue still gets a row.
        let direct = format!("@direct_{nonce}");
        store.finish_crawl_task(&task(&direct), "failed", Some("timeout")).await.unwrap();
        assert_eq!(state_of(&store, &direct).await.as_deref(), Some("failed"), "[{name}]");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn peer_scores_update_in_one_batch_without_touching_updated_at() {
    for (name, store) in backends().await {
        let base = -((SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() % 1_000_000_000) as i64) - 10;
        let mk = |id: i64| TgPeer {
            id,
            username: Some(format!("score_{}", -id)),
            invite_hash: None,
            peer_type: "channel".into(),
            title: "t".into(),
            about: String::new(),
            member_count: 10,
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
        };
        store.upsert_peer(&mk(base)).await.unwrap();
        store.upsert_peer(&mk(base - 1)).await.unwrap();
        let before = store.get_peer(base).await.unwrap().unwrap().updated_at;
        store.update_peer_scores(&[(base, 0.83, false), (base - 1, 0.05, true)]).await.unwrap();
        let a = store.get_peer(base).await.unwrap().unwrap();
        let b = store.get_peer(base - 1).await.unwrap().unwrap();
        assert_eq!((a.tgcred_score, a.impersonation_risk), (0.83, false), "[{name}]");
        assert_eq!((b.tgcred_score, b.impersonation_risk), (0.05, true), "[{name}]");
        if name == "postgres" {
            assert_eq!(a.updated_at, before, "[{name}] scores are derived data");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_peers_include_held_ones_but_not_retired_ones() {
    for (name, store) in backends().await {
        let base = -((SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() % 1_000_000_000) as i64) - 5_000_000_000;
        for (offset, status) in [(0, "active"), (1, "pending"), (2, "dead"), (3, "blacklisted")] {
            let id = base - offset;
            store
                .upsert_peer(&TgPeer {
                    id,
                    username: Some(format!("live_{}", -id)),
                    invite_hash: None,
                    peer_type: "channel".into(),
                    title: "t".into(),
                    about: String::new(),
                    member_count: 10,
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
                })
                .await
                .unwrap();
            store.set_peer_status(id, status).await.unwrap();
        }
        let live: Vec<i64> = store.list_all_peers().await.unwrap().into_iter().map(|p| p.id).filter(|id| (base - 3..=base).contains(id)).collect();
        assert!(live.contains(&base) && live.contains(&(base - 1)), "[{name}] {live:?}");
        assert_eq!(live.len(), 2, "[{name}] retired and taken-down peers are not live: {live:?}");
        let by_title = store.find_peers_by_title("t").await.unwrap();
        assert!(!by_title.is_empty(), "[{name}]");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blacklisted_peers_are_found_in_one_batch() {
    for (name, store) in backends().await {
        let base = -((SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() % 1_000_000_000) as i64) - 9_000_000_000;
        let by_id = base;
        let by_name = base - 1;
        let clean = base - 2;
        store.add_blacklist_rule("peer_id", &by_id.to_string(), "test").await.unwrap();
        let uname = format!("BadName_{}", -base);
        store.add_blacklist_rule("username", &uname, "test").await.unwrap();
        let hits = store
            .blacklisted_peers(&[
                (by_id, None),
                (by_name, Some(uname.to_lowercase())),
                (clean, Some(format!("fine_{}", -base))),
            ])
            .await
            .unwrap();
        assert!(hits.contains(&by_id) && hits.contains(&by_name), "[{name}] {hits:?}");
        assert!(!hits.contains(&clean), "[{name}]");
        assert!(store.blacklisted_peers(&[]).await.unwrap().is_empty(), "[{name}]");
    }
}
