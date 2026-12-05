//! Session loading from TG_SESSIONS_JSON (no network: rejected sessions never connect).

use sousou_core::AppConfig;
use sousou_crawler::MtprotoAccountPool;
use sousou_storage::MemoryStorage;
use std::sync::Arc;

fn config(json: &str) -> AppConfig {
    let mut cfg = AppConfig::from_env();
    cfg.tg_api_id = 12345;
    cfg.tg_sessions_dir = "/nonexistent-sessions-dir".into();
    cfg.tg_sessions_json = json.into();
    cfg
}

#[tokio::test]
async fn sessions_without_an_auth_key_or_malformed_json_are_not_loaded() {
    let storage = Arc::new(MemoryStorage::new());
    // An export taken before login finished: data-center addresses but no auth key.
    let no_key = r#"{"home_dc": 2, "dc_options": {}}"#;
    let pool = MtprotoAccountPool::initialize(&config(no_key), storage.clone()).await;
    assert_eq!(pool.active_count(), 0);
    let pool = MtprotoAccountPool::initialize(&config("not json"), storage.clone()).await;
    assert_eq!(pool.active_count(), 0);
    let pool = MtprotoAccountPool::initialize(&config(&format!("[{no_key}, {no_key}]")), storage).await;
    assert_eq!(pool.active_count(), 0);
}
