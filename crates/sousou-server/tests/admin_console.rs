//! HTTP-level tests for the admin console API (`/api/admin/*`) and the money-moving
//! public endpoints, served by a real axum listener over the in-memory backend.

use serde_json::{json, Value};
use sousou_admin::{build_admin_router, AdminState};
use sousou_core::*;
use sousou_crawler::ThreeChannelCrawler;
use sousou_index::{seed::seed_demo_ecosystem, SearchEngine};
use sousou_storage::MemoryStorage;
use std::sync::Arc;

const TOKEN: &str = "test-admin-token";
const HOOK_SECRET: &str = "test-webhook-secret";

struct Harness {
    base: String,
    http: reqwest::Client,
    storage: Arc<MemoryStorage>,
    engine: Arc<SearchEngine>,
}

impl Harness {
    async fn start() -> Self {
        let mut config = AppConfig::from_env();
        config.bot_endpoints.clear();
        config.database_url = None;
        config.admin_api_token = TOKEN.into();
        config.payment_webhook_secret = HOOK_SECRET.into();

        let storage = Arc::new(MemoryStorage::new());
        let engine = SearchEngine::new_in_memory(storage.clone()).await.unwrap();
        seed_demo_ecosystem(&engine).await.unwrap();
        let crawler = ThreeChannelCrawler::new(&config, engine.clone()).await;
        let app = build_admin_router(AdminState { config, engine: engine.clone(), crawler });

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            base: format!("http://{addr}"),
            http: reqwest::Client::new(),
            storage,
            engine,
        }
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>, token: Option<&str>) -> (u16, Value) {
        let url = format!("{}{}", self.base, path);
        let mut req = match method {
            "GET" => self.http.get(&url),
            "POST" => self.http.post(&url),
            "PUT" => self.http.put(&url),
            "DELETE" => self.http.delete(&url),
            _ => unreachable!(),
        };
        if let Some(t) = token {
            req = req.header("x-admin-token", t);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    async fn admin(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call(method, path, body, Some(TOKEN)).await
    }
}

#[tokio::test]
async fn console_requires_the_admin_token() {
    let h = Harness::start().await;
    assert_eq!(h.call("GET", "/api/admin/overview", None, None).await.0, 401);
    assert_eq!(h.call("GET", "/api/admin/overview", None, Some("wrong")).await.0, 401);
    assert_eq!(h.call("POST", "/api/admin/takedown", Some(json!({"target": "@x", "reason": "r"})), None).await.0, 401);

    let (status, body) = h.admin("GET", "/api/admin/overview", None).await;
    assert_eq!(status, 200, "{body}");
    assert!(body["metrics"]["total_peers"].as_u64().unwrap() > 0);
    assert!(body["finance"]["pending_ad_reviews"].is_number());
}

#[tokio::test]
async fn ad_review_flow_gates_serving_and_is_audited() {
    let h = Harness::start().await;
    h.storage.credit_ad_wallet(5001, 1_000, "dep-5001", "test").await.unwrap();
    let id = h
        .storage
        .create_ad_campaign(AdCampaign {
            owner_tg_uid: 5001,
            advertiser: "UID:5001".into(),
            placement: "top_keyword".into(),
            keywords: vec!["猫探测试词".into()],
            match_mode: "broad".into(),
            title: "pending creative".into(),
            target_url: "https://t.me/example".into(),
            bid_cpm_cents: 500,
            daily_budget_cents: 1_000,
            audit_status: "pending".into(),
            is_active: true,
            ..Default::default()
        })
        .await
        .unwrap();

    let (_, queue) = h.admin("GET", "/api/admin/ads?status=pending", None).await;
    assert!(queue.as_array().unwrap().iter().any(|a| a["id"] == id));

    let (status, _) = h.admin("POST", &format!("/api/admin/ads/{id}/review"), Some(json!({"approve": false}))).await;
    assert_eq!(status, 400, "rejection without a note is refused");
    let (status, ad) = h
        .admin("POST", &format!("/api/admin/ads/{id}/review"), Some(json!({"approve": true, "note": ""})))
        .await;
    assert_eq!((status, ad["audit_status"].as_str()), (200, Some("approved")));
    assert!(h.storage.list_active_ads(true).await.unwrap().iter().any(|a| a.id == id));

    let (status, ad) = h.admin("POST", &format!("/api/admin/ads/{id}/active"), Some(json!({"active": false}))).await;
    assert_eq!((status, ad["is_active"].as_bool()), (200, Some(false)));
    assert_eq!(h.admin("POST", "/api/admin/ads/999999/review", Some(json!({"approve": true}))).await.0, 404);

    let (_, audit) = h.admin("GET", "/api/admin/audit", None).await;
    let actions: Vec<&str> = audit.as_array().unwrap().iter().filter_map(|e| e["action"].as_str()).collect();
    assert!(actions.contains(&"ad.approve") && actions.contains(&"ad.pause"), "{actions:?}");
}

#[tokio::test]
async fn manual_adjustments_are_validated_idempotent_and_ledgered() {
    let h = Harness::start().await;
    let credit = json!({"balance": "ad", "amount_cents": 500, "memo": "offline USDT", "request_id": "req-1"});
    let (status, body) = h.admin("POST", "/api/admin/wallets/6001/adjust", Some(credit.clone())).await;
    assert_eq!(status, 200, "{body}");
    h.admin("POST", "/api/admin/wallets/6001/adjust", Some(credit)).await;
    assert_eq!(h.storage.get_wallet(6001).await.unwrap().ad_balance_cents, 500, "double submit applied once");

    let (status, body) = h
        .admin("POST", "/api/admin/wallets/6001/adjust", Some(json!({"balance": "ad", "amount_cents": -600, "memo": "x"})))
        .await;
    assert_eq!((status, body["available_cents"].as_i64()), (409, Some(500)));
    let (status, _) = h
        .admin("POST", "/api/admin/wallets/6001/adjust", Some(json!({"balance": "ad", "amount_cents": 100, "memo": "  "})))
        .await;
    assert_eq!(status, 400, "memo required");
    let (status, _) = h
        .admin("POST", "/api/admin/wallets/6001/adjust", Some(json!({"balance": "ad", "amount_cents": 0, "memo": "zero"})))
        .await;
    assert_eq!(status, 400);

    let (_, detail) = h.admin("GET", "/api/admin/wallets/6001", None).await;
    assert_eq!(detail["wallet"]["ad_balance_cents"], 500);
    assert_eq!(detail["transactions"].as_array().unwrap().len(), 1);
    assert_eq!(detail["transactions"][0]["tx_kind"], "admin_credit");
}

#[tokio::test]
async fn withdrawals_are_reviewed_once() {
    let h = Harness::start().await;
    h.storage.adjust_wallet(7001, BalanceKind::Earning, 2_000, "seed-7001", "seed").await.unwrap();
    let a = h.storage.create_withdrawal(7001, 1_200, "TRC20", "TXYZopYRdj2D9XRtbG411XZZ3kM5VkAeBf").await.unwrap();
    let b = h.storage.create_withdrawal(7001, 800, "TRC20", "TXYZopYRdj2D9XRtbG411XZZ3kM5VkAeBf").await.unwrap();

    // The demo seed carries its own pending withdrawals, so count only this user's.
    let (_, pending) = h.admin("GET", "/api/admin/withdrawals?status=pending", None).await;
    let mine: Vec<&Value> = pending.as_array().unwrap().iter().filter(|w| w["tg_user_id"] == 7001).collect();
    assert_eq!(mine.len(), 2);
    let seeded: i64 = pending.as_array().unwrap().iter().filter(|w| w["tg_user_id"] != 7001).map(|w| w["amount_cents"].as_i64().unwrap()).sum();
    let (_, overview) = h.admin("GET", "/api/admin/overview", None).await;
    assert_eq!(overview["finance"]["pending_withdrawal_cents"], 2_000 + seeded);

    assert_eq!(h.admin("POST", &format!("/api/admin/withdrawals/{}/paid", a.id), Some(json!({"payout_tx_hash": ""}))).await.0, 400);
    let (status, paid) = h
        .admin("POST", &format!("/api/admin/withdrawals/{}/paid", a.id), Some(json!({"payout_tx_hash": "abc123"})))
        .await;
    assert_eq!((status, paid["status"].as_str()), (200, Some("paid")));
    assert_eq!(h.admin("POST", &format!("/api/admin/withdrawals/{}/paid", a.id), Some(json!({"payout_tx_hash": "again"}))).await.0, 404);

    let (status, _) = h
        .admin("POST", &format!("/api/admin/withdrawals/{}/reject", b.id), Some(json!({"reason": "wrong chain"})))
        .await;
    assert_eq!(status, 200);
    assert_eq!(h.storage.get_wallet(7001).await.unwrap().earning_balance_cents, 800, "rejected amount refunded");
}

#[tokio::test]
async fn report_takedown_removes_peer_from_search() {
    let h = Harness::start().await;
    let search = || async {
        h.engine
            .search(SearchRequest {
                raw_query: "ssni888".into(),
                bot_profile: BotProfileMode::FullAccess,
                ..Default::default()
            })
            .await
            .unwrap()
    };
    assert!(search().await.hits.iter().any(|hit| hit.document.peer_id == 2001), "seed peer is searchable");

    let report_id = h.storage.create_report(Some(42), "https://t.me/hd_cinema_archive", "piracy").await.unwrap();
    let (_, open) = h.admin("GET", "/api/admin/reports", None).await;
    assert!(open.as_array().unwrap().iter().any(|r| r["id"] == report_id));

    let (status, body) = h
        .admin("POST", &format!("/api/admin/reports/{report_id}/resolve"), Some(json!({"action": "takedown", "note": "confirmed"})))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["report"]["status"], "resolved");
    assert!(body["takedown"]["removed_documents"].as_u64().unwrap() >= 2);

    assert!(!search().await.hits.iter().any(|hit| hit.document.peer_id == 2001), "taken-down peer must vanish");
    assert!(h.storage.get_document("msg:2001:888").await.unwrap().is_none());
    let (_, peers) = h.admin("GET", "/api/admin/peers?q=hd_cinema", None).await;
    assert_eq!(peers[0]["status"], "blacklisted");
    assert_eq!(peers[0]["doc_count"], 0);

    // Single-message takedown by link, and pre-emptive username block for unknown peers.
    let (status, body) = h
        .admin("POST", "/api/admin/takedown", Some(json!({"target": "https://t.me/repost_clone_mirror/102", "reason": "dmca"})))
        .await;
    assert_eq!((status, body["doc_id"].as_str()), (200, Some("msg:2003:102")));
    let (status, body) = h
        .admin("POST", "/api/admin/takedown", Some(json!({"target": "@never_seen_chan", "reason": "scam"})))
        .await;
    assert_eq!((status, body["scope"].as_str()), (200, Some("username_rule")));
    assert!(h.storage.is_peer_blacklisted(0, Some("never_seen_chan")).await.unwrap());
    assert_eq!(h.admin("POST", "/api/admin/takedown", Some(json!({"target": "@x y", "reason": "r"}))).await.0, 400);
}

#[tokio::test]
async fn weights_are_validated_and_persisted() {
    let h = Harness::start().await;
    let (_, mut weights) = h.call("GET", "/api/weights", None, None).await;
    weights["bm25_weight"] = json!(-1.0);
    assert_eq!(h.call("PUT", "/api/weights", Some(weights.clone()), Some(TOKEN)).await.0, 400);
    weights["bm25_weight"] = json!(0.55);
    assert_eq!(h.call("PUT", "/api/weights", Some(weights.clone()), None).await.0, 401);
    let (status, body) = h.call("PUT", "/api/weights", Some(weights), Some(TOKEN)).await;
    assert_eq!((status, body["persisted"].as_bool()), (200, Some(true)));

    // A fresh engine on the same storage (i.e. after a restart) restores them.
    let restarted = SearchEngine::new_in_memory(h.storage.clone()).await.unwrap();
    assert!(restarted.load_persisted_weights().await.unwrap());
    assert_eq!(restarted.weights.read().bm25_weight, 0.55);
}

#[tokio::test]
async fn usdt_webhook_validates_and_dedupes() {
    let h = Harness::start().await;
    let hook = |amount: i64, secret: &str| {
        json!({"secret": secret, "tx_hash": "tx-abc", "tg_user_id": 8001, "amount_usdt_cents": amount, "chain": "TRC20"})
    };
    assert_eq!(h.call("POST", "/api/payments/usdt-webhook", Some(hook(500, "nope")), None).await.0, 401);
    assert_eq!(h.call("POST", "/api/payments/usdt-webhook", Some(hook(-500, HOOK_SECRET)), None).await.0, 400);
    assert_eq!(h.call("POST", "/api/payments/usdt-webhook", Some(hook(500, HOOK_SECRET)), None).await.0, 200);
    assert_eq!(h.call("POST", "/api/payments/usdt-webhook", Some(hook(500, HOOK_SECRET)), None).await.0, 200);
    assert_eq!(h.storage.get_wallet(8001).await.unwrap().ad_balance_cents, 500, "replayed tx credited once");
}

#[tokio::test]
async fn rereview_starts_with_or_without_options_and_records_them() {
    let h = Harness::start().await;
    // The keywords page posts without a body; the content page sends options.
    let (status, body) = h.call("POST", "/api/admin/curation/rereview", None, Some(TOKEN)).await;
    assert_eq!(status, 200, "{body}");
    let mut done = false;
    for _ in 0..100 {
        let (_, log) = h.call("GET", "/api/admin/audit?limit=20", None, Some(TOKEN)).await;
        if log.as_array().unwrap().iter().any(|e| e["action"] == "curation.rereview.done") {
            done = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(done, "first pass finished");
    // Scripts often send a JSON content type with no body at all.
    let raw = h
        .http
        .post(format!("{}/api/admin/curation/rereview", h.base))
        .header("x-admin-token", TOKEN)
        .header("content-type", "application/json")
        .send()
        .await
        .unwrap();
    assert!(matches!(raw.status().as_u16(), 200 | 409), "empty JSON body is accepted: {}", raw.status());
    for _ in 0..100 {
        let (_, log) = h.call("GET", "/api/admin/audit?limit=50", None, Some(TOKEN)).await;
        let n = log.as_array().unwrap().iter().filter(|e| e["action"] == "curation.rereview.done").count();
        if n >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let (status, body) = h.call("POST", "/api/admin/curation/rereview", Some(json!({ "fresh_ai": true })), Some(TOKEN)).await;
    assert_eq!(status, 200, "{body}");
    let (_, log) = h.call("GET", "/api/admin/audit?limit=20", None, Some(TOKEN)).await;
    let starts: Vec<&Value> = log.as_array().unwrap().iter().filter(|e| e["action"] == "curation.rereview.start").collect();
    assert!(starts.iter().any(|e| e["detail"]["fresh_ai"] == true), "{starts:?}");
    assert!(starts.iter().any(|e| e["detail"]["fresh_ai"] == false), "{starts:?}");
}

#[tokio::test]
async fn pasted_seed_lists_are_queued_once_as_ordinary_discoveries() {
    let h = Harness::start().await;
    let text = "https://cn.tgstat.com/channel/@seed_alpha 1.2万\nhttps://t.me/seed_beta\n@seed_gamma t.me/joinchat/AAAAAAAAAAAA";
    let (status, body) = h.call("POST", "/api/admin/seeds", Some(json!({ "text": text, "source": "tgstat" })), Some(TOKEN)).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!((body["found"].as_u64(), body["queued"].as_u64()), (Some(3), Some(3)), "{body}");
    // Importing the same list again queues nothing new.
    let (_, again) = h.call("POST", "/api/admin/seeds", Some(json!({ "text": text })), Some(TOKEN)).await;
    assert_eq!(again["queued"].as_u64(), Some(0), "{again}");
    // A seed can't pose as a trusted source (which would skip the size gate).
    let (_, posing) = h.call("POST", "/api/admin/seeds", Some(json!({ "text": "@seed_delta", "source": "admin" })), Some(TOKEN)).await;
    assert_eq!(posing["source"], "seed", "{posing}");
    let subs = h.storage.list_submissions(100).await.unwrap();
    let alpha = subs.iter().find(|(_, t, _)| t.target == "@seed_alpha").expect("queued");
    assert_eq!(alpha.1.source, "tgstat");
}
