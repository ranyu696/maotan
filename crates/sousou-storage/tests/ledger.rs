//! Money-path invariants, run against both storage backends.
//!
//! MemoryStorage always runs. The PostgreSQL + Redis backend runs when
//! `TEST_DATABASE_URL` and `TEST_REDIS_URL` are set (use a throwaway database: the
//! suite writes real rows, scoped to random user ids so concurrent runs do not clash).

use sousou_core::*;
use sousou_storage::{MemoryStorage, PostgresRedisStorage};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

type Store = Arc<dyn StorageRepository>;

async fn backends() -> Vec<(&'static str, Store)> {
    let mut out: Vec<(&'static str, Store)> = vec![("memory", Arc::new(MemoryStorage::new()))];
    match (std::env::var("TEST_DATABASE_URL"), std::env::var("TEST_REDIS_URL")) {
        (Ok(db), Ok(redis)) => {
            let pg = PostgresRedisStorage::connect(&db, &redis)
                .await
                .expect("TEST_DATABASE_URL/TEST_REDIS_URL set but connection failed");
            out.push(("postgres", Arc::new(pg)));
        }
        _ => eprintln!("TEST_DATABASE_URL/TEST_REDIS_URL not set: skipping PostgreSQL backend"),
    }
    out
}

/// Random-ish user id so repeated runs against one database never collide.
fn uid() -> i64 {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as i64;
    static SEQ: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
    900_000_000_000 + (nanos % 1_000_000_000) * 100 + SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 100
}

fn self_serve_ad(owner: i64, bid_cpm_cents: i32, daily_budget_cents: i32) -> AdCampaign {
    AdCampaign {
        owner_tg_uid: owner,
        advertiser: format!("UID:{owner}"),
        placement: "top_keyword".into(),
        keywords: vec![format!("kw{owner}")],
        match_mode: "broad".into(),
        title: "test creative".into(),
        target_url: "https://t.me/example".into(),
        bid_cpm_cents,
        daily_budget_cents,
        audit_status: "approved".into(),
        is_active: true,
        ..Default::default()
    }
}

/// Every cent in a wallet must be explained by the ledger.
async fn assert_ledger_reconciles(name: &str, store: &Store, user: i64) {
    let wallet = store.get_wallet(user).await.unwrap();
    let txs = store.list_wallet_transactions(Some(user), 10_000).await.unwrap();
    let sum = |kind: &str| txs.iter().filter(|t| t.balance_kind == kind).map(|t| t.amount_cents).sum::<i64>();
    assert_eq!(sum("ad"), wallet.ad_balance_cents, "[{name}] ad ledger != balance for {user}: {txs:#?}");
    assert_eq!(sum("earning"), wallet.earning_balance_cents, "[{name}] earning ledger != balance for {user}");
}

async fn is_listed(store: &Store, id: i64) -> bool {
    store.list_active_ads(true).await.unwrap().iter().any(|a| a.id == id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cpm_billing_debits_wallet_with_sub_cent_precision() {
    for (name, store) in backends().await {
        let owner = uid();
        store.credit_ad_wallet(owner, 500, &format!("dep:{owner}"), "test deposit").await.unwrap();
        // 2500 cents CPM = 2.5 cents per impression.
        let id = store.create_ad_campaign(self_serve_ad(owner, 2500, 100_000)).await.unwrap();
        for _ in 0..4 {
            store.charge_ad_impression(id).await.unwrap();
        }
        let ad = store.get_ad_campaign(id).await.unwrap().unwrap();
        assert_eq!(ad.impressions, 4, "[{name}]");
        assert_eq!(ad.total_spent_cents, 10, "[{name}] 4 x 2.5c");
        assert_eq!(ad.spent_today_cents, 10, "[{name}]");
        assert_eq!(store.get_wallet(owner).await.unwrap().ad_balance_cents, 490, "[{name}]");

        // 333 CPM: three impressions accrue 999 millicents (nothing billed), the fourth bills 1 cent.
        let cheap = store.create_ad_campaign(self_serve_ad(owner, 333, 100_000)).await.unwrap();
        for _ in 0..3 {
            store.charge_ad_impression(cheap).await.unwrap();
        }
        assert_eq!(store.get_ad_campaign(cheap).await.unwrap().unwrap().total_spent_cents, 0, "[{name}]");
        store.charge_ad_impression(cheap).await.unwrap();
        assert_eq!(store.get_ad_campaign(cheap).await.unwrap().unwrap().total_spent_cents, 1, "[{name}]");
        assert_eq!(store.get_wallet(owner).await.unwrap().ad_balance_cents, 489, "[{name}]");
        assert_ledger_reconciles(name, &store, owner).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exhausted_wallet_or_budget_stops_serving() {
    for (name, store) in backends().await {
        let owner = uid();
        store.credit_ad_wallet(owner, 3, &format!("dep:{owner}"), "test").await.unwrap();
        let id = store.create_ad_campaign(self_serve_ad(owner, 2500, 100_000)).await.unwrap();
        assert!(is_listed(&store, id).await, "[{name}] funded ad should serve");
        store.charge_ad_impression(id).await.unwrap(); // 2c billed, 0.5c carried
        store.charge_ad_impression(id).await.unwrap(); // 3c due, only 1c left
        let w = store.get_wallet(owner).await.unwrap();
        assert_eq!(w.ad_balance_cents, 0, "[{name}] never goes negative");
        assert_eq!(store.get_ad_campaign(id).await.unwrap().unwrap().total_spent_cents, 3, "[{name}]");
        assert!(!is_listed(&store, id).await, "[{name}] broke advertiser must stop serving");
        assert_ledger_reconciles(name, &store, owner).await;

        // Daily budget cap.
        let rich = uid();
        store.credit_ad_wallet(rich, 10_000, &format!("dep:{rich}"), "test").await.unwrap();
        let capped = store.create_ad_campaign(self_serve_ad(rich, 1000, 3)).await.unwrap();
        for _ in 0..3 {
            store.charge_ad_impression(capped).await.unwrap();
        }
        assert!(!is_listed(&store, capped).await, "[{name}] daily budget reached");

        // House sponsorships (owner 0) serve without any wallet and bill nobody.
        let mut house = self_serve_ad(0, 1000, 1_000_000);
        house.advertiser = "house".into();
        let house_id = store.create_ad_campaign(house).await.unwrap();
        assert!(is_listed(&store, house_id).await, "[{name}]");
        store.charge_ad_impression(house_id).await.unwrap();
        assert_eq!(store.get_ad_campaign(house_id).await.unwrap().unwrap().total_spent_cents, 1, "[{name}]");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ads_require_review_before_serving() {
    for (name, store) in backends().await {
        let owner = uid();
        store.credit_ad_wallet(owner, 1_000, &format!("dep:{owner}"), "test").await.unwrap();
        let mut ad = self_serve_ad(owner, 200, 10_000);
        ad.audit_status = "pending".into();
        let id = store.create_ad_campaign(ad).await.unwrap();
        assert!(!is_listed(&store, id).await, "[{name}] pending must not serve");
        assert!(
            store.list_ads_admin(Some("pending"), 1000).await.unwrap().iter().any(|a| a.id == id),
            "[{name}] shows up in the review queue"
        );
        let approved = store.review_ad_campaign(id, true, "").await.unwrap().unwrap();
        assert_eq!(approved.audit_status, "approved", "[{name}]");
        assert!(is_listed(&store, id).await, "[{name}]");
        store.set_ad_active(id, false).await.unwrap().unwrap();
        assert!(!is_listed(&store, id).await, "[{name}] paused");
        let rejected = store.review_ad_campaign(id, false, "misleading").await.unwrap().unwrap();
        assert_eq!(rejected.review_note, "misleading", "[{name}]");
        assert!(store.review_ad_campaign(-1, true, "").await.unwrap().is_none(), "[{name}]");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deposits_and_adjustments_are_idempotent_and_never_overdraw() {
    for (name, store) in backends().await {
        let user = uid();
        let tx = format!("tron:{user}");
        store.credit_ad_wallet(user, 700, &tx, "TRC20 recharge").await.unwrap();
        store.credit_ad_wallet(user, 700, &tx, "TRC20 recharge").await.unwrap();
        let w = store.get_wallet(user).await.unwrap();
        assert_eq!((w.ad_balance_cents, w.total_recharged_cents), (700, 700), "[{name}] replayed webhook");

        store.adjust_wallet(user, BalanceKind::Ad, 300, &format!("admin:{user}:a"), "offline top-up").await.unwrap();
        store.adjust_wallet(user, BalanceKind::Ad, 300, &format!("admin:{user}:a"), "offline top-up").await.unwrap();
        assert_eq!(store.get_wallet(user).await.unwrap().ad_balance_cents, 1000, "[{name}] replayed admin credit");

        let err = store
            .adjust_wallet(user, BalanceKind::Ad, -1001, &format!("admin:{user}:b"), "too much")
            .await
            .unwrap_err();
        assert!(matches!(err, SousouError::InsufficientBalance { available: 1000, .. }), "[{name}] {err:?}");
        // The rejected debit must not leave a ledger row behind (or block its id).
        store.adjust_wallet(user, BalanceKind::Ad, -400, &format!("admin:{user}:b"), "refund").await.unwrap();
        assert_eq!(store.get_wallet(user).await.unwrap().ad_balance_cents, 600, "[{name}]");
        assert_ledger_reconciles(name, &store, user).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_swaps_cannot_double_spend() {
    for (name, store) in backends().await {
        let user = uid();
        store.adjust_wallet(user, BalanceKind::Earning, 400, &format!("seed:{user}"), "seed").await.unwrap();
        let mut handles = Vec::new();
        for _ in 0..10 {
            let s = store.clone();
            handles.push(tokio::spawn(async move { s.swap_earning_to_ad_balance(user, 100).await.is_ok() }));
        }
        let mut ok = 0;
        for h in handles {
            if h.await.unwrap() {
                ok += 1;
            }
        }
        assert_eq!(ok, 4, "[{name}] exactly 400/100 swaps may succeed");
        let w = store.get_wallet(user).await.unwrap();
        assert_eq!((w.earning_balance_cents, w.ad_balance_cents), (0, 400), "[{name}]");
        assert_ledger_reconciles(name, &store, user).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn withdrawals_freeze_then_pay_or_refund() {
    for (name, store) in backends().await {
        let user = uid();
        store.adjust_wallet(user, BalanceKind::Earning, 1000, &format!("seed:{user}"), "seed").await.unwrap();

        let first = store.create_withdrawal(user, 700, "TRC20", "TXYZopYRdj2D9XRtbG411XZZ3kM5VkAeBf").await.unwrap();
        assert_eq!(first.status, "pending", "[{name}]");
        assert_eq!(store.get_wallet(user).await.unwrap().earning_balance_cents, 300, "[{name}] frozen");
        assert!(
            matches!(
                store.create_withdrawal(user, 400, "TRC20", "T...").await,
                Err(SousouError::InsufficientBalance { available: 300, .. })
            ),
            "[{name}]"
        );

        let rejected = store.reject_withdrawal(first.id, "address mismatch").await.unwrap();
        assert_eq!(rejected.status, "rejected", "[{name}]");
        assert_eq!(store.get_wallet(user).await.unwrap().earning_balance_cents, 1000, "[{name}] refunded");
        assert!(matches!(store.reject_withdrawal(first.id, "again").await, Err(SousouError::NotFound(_))), "[{name}] no double refund");
        assert!(matches!(store.complete_withdrawal(first.id, "0xhash").await, Err(SousouError::NotFound(_))), "[{name}]");

        let second = store.create_withdrawal(user, 500, "TON", "EQD4FPq-PRDieyQKkizFTRtSDyucUIqrj0v_zXJmqaDp6_0t").await.unwrap();
        let paid = store.complete_withdrawal(second.id, "tonhash").await.unwrap();
        assert_eq!((paid.status.as_str(), paid.payout_tx_hash.as_deref()), ("paid", Some("tonhash")), "[{name}]");
        assert!(matches!(store.complete_withdrawal(second.id, "again").await, Err(SousouError::NotFound(_))), "[{name}]");
        assert_eq!(store.get_wallet(user).await.unwrap().earning_balance_cents, 500, "[{name}]");
        assert!(
            store.list_withdrawals(Some("paid"), Some(user), 10).await.unwrap().iter().any(|w| w.id == second.id),
            "[{name}]"
        );
        assert_ledger_reconciles(name, &store, user).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reports_settings_and_analytics_round_trip() {
    for (name, store) in backends().await {
        let reporter = uid();
        let id = store.create_report(Some(reporter), "@scam_chan", "fake VIP group").await.unwrap();
        let fetched = store.get_report(id).await.unwrap().unwrap();
        assert_eq!((fetched.status.as_str(), fetched.target.as_str()), ("open", "@scam_chan"), "[{name}]");
        let resolved = store.resolve_report(id, "dismissed", "not actionable").await.unwrap().unwrap();
        assert_eq!(resolved.status, "dismissed", "[{name}]");

        let key = format!("test_setting_{reporter}");
        assert!(store.get_setting(&key).await.unwrap().is_none(), "[{name}]");
        store.put_setting(&key, &serde_json::json!({"a": 1})).await.unwrap();
        store.put_setting(&key, &serde_json::json!({"a": 2})).await.unwrap();
        assert_eq!(store.get_setting(&key).await.unwrap(), Some(serde_json::json!({"a": 2})), "[{name}]");

        let miss = format!("nothing-here-{reporter}");
        let hit = format!("popular-{reporter}");
        for (q, n) in [(&miss, 0usize), (&miss, 0), (&hit, 5)] {
            store.record_search_log(Some(reporter), None, "test_bot", q, "all", n, 12, "private").await.unwrap();
        }
        let a = store.query_analytics(1, 10_000).await.unwrap();
        let zero = a.zero_result_queries.iter().find(|q| q.query == miss).expect("zero-result query listed");
        assert_eq!(zero.count, 2, "[{name}]");
        assert!(a.top_queries.iter().any(|q| q.query == hit && q.avg_results == 5.0), "[{name}]");
        assert!(!a.zero_result_queries.iter().any(|q| q.query == hit), "[{name}]");
    }
}
