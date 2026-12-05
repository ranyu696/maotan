//! Prohibited-keyword lists edited through the admin API take effect immediately and
//! persist. One test only: the lists are process-global.

use serde_json::{json, Value};
use sousou_admin::{build_admin_router, AdminState};
use sousou_algo::SafetySentinel;
use sousou_core::*;
use sousou_crawler::ThreeChannelCrawler;
use sousou_index::SearchEngine;
use sousou_storage::MemoryStorage;
use std::sync::Arc;

const TOKEN: &str = "kw-test-token";

#[tokio::test]
async fn keyword_lists_are_editable_live_and_persisted() {
    let mut config = AppConfig::from_env();
    config.bot_endpoints.clear();
    config.admin_api_token = TOKEN.into();
    let storage = Arc::new(MemoryStorage::new());
    let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
    let crawler = ThreeChannelCrawler::new(&config, engine.clone()).await;
    let app = build_admin_router(AdminState { config, engine, crawler });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::new();
    let call = |method: reqwest::Method, path: &str, body: Option<Value>, auth: bool| {
        let mut req = http.request(method, format!("{base}{path}"));
        if auth {
            req = req.header("x-admin-token", TOKEN);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        async move {
            let resp = req.send().await.unwrap();
            let status = resp.status().as_u16();
            (status, resp.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    let terms_of = |v: &Value, id: &str| -> Vec<String> {
        v["categories"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap()["terms"]
            .as_array().unwrap().iter().map(|t| t.as_str().unwrap().to_string()).collect()
    };

    assert_eq!(call(reqwest::Method::GET, "/api/admin/keywords", None, false).await.0, 401);
    let (status, lists) = call(reqwest::Method::GET, "/api/admin/keywords", None, true).await;
    assert_eq!(status, 200);
    let mut hard = terms_of(&lists, "hard_block");

    // Add a new hard-block term: it blocks immediately, everywhere.
    assert!(SafetySentinel::check_text("某某违禁暗语测试").is_ok());
    hard.push("违禁暗语".into());
    let (status, after) = call(reqwest::Method::PUT, "/api/admin/keywords/hard_block", Some(json!({ "terms": hard })), true).await;
    assert_eq!(status, 200, "{after}");
    assert!(SafetySentinel::check_text("某某违禁暗语测试").is_err(), "new term takes effect at once");
    assert!(storage.get_setting(sousou_algo::keywords::SETTINGS_KEY).await.unwrap().is_some(), "persisted");

    // Every list is editable: removing a minor term turns that part of the gate off.
    let (status, after) = call(reqwest::Method::PUT, "/api/admin/keywords/minor_strong", Some(json!({ "terms": ["幼女"] })), true).await;
    assert_eq!(status, 200);
    assert_eq!(terms_of(&after, "minor_strong"), vec!["幼女".to_string()]);
    assert!(SafetySentinel::check_query("萝莉").is_ok(), "no longer listed");
    let (status, _) = call(reqwest::Method::POST, "/api/admin/keywords/minor_strong/reset", None, true).await;
    assert_eq!(status, 200);
    assert!(SafetySentinel::check_query("萝莉").is_err(), "back after reset");

    // Rule tester reports what fires.
    let (_, test) = call(reqwest::Method::POST, "/api/admin/keywords/test", Some(json!({ "text": "8T娱乐城 首存返水" })), true).await;
    assert_eq!(test["channel_verdict"]["decision"], "reject");
    assert_eq!(test["channel_verdict"]["reason"], "gambling");

    // Reset restores defaults (and drops the custom term).
    let (status, after) = call(reqwest::Method::POST, "/api/admin/keywords/hard_block/reset", None, true).await;
    assert_eq!(status, 200);
    assert!(!terms_of(&after, "hard_block").contains(&"违禁暗语".to_string()));
    assert_eq!(call(reqwest::Method::PUT, "/api/admin/keywords/nope", Some(json!({ "terms": [] })), true).await.0, 404);

    let (_, audit) = call(reqwest::Method::GET, "/api/admin/audit", None, true).await;
    assert!(audit.as_array().unwrap().iter().any(|e| e["action"] == "keywords.update" && e["detail"]["added"][0] == "违禁暗语"));
}
