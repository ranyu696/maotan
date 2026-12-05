use axum::{
    extract::{Query as UrlQuery, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sousou_core::*;
use sousou_crawler::{SnowballTarget, ThreeChannelCrawler};
use sousou_index::SearchEngine;
use std::sync::Arc;
use tower_http::cors::CorsLayer;
use tracing::info;

pub mod console;
pub mod webapp_auth;

const DASHBOARD_HTML: &str = include_str!("admin/index.html");
const DASHBOARD_CSS: &str = include_str!("admin/admin.css");
const DASHBOARD_JS: &str = include_str!("admin/admin.js");

/// The console renders crawled, attacker-controlled text, so the page runs under a
/// strict CSP: scripts only from our own origin and Trusted Types enforced, which turns
/// any accidental string-to-innerHTML into a hard error instead of an XSS.
const DASHBOARD_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
    img-src 'self' data:; base-uri 'none'; form-action 'self'; frame-ancestors 'none'; \
    require-trusted-types-for 'script'; trusted-types 'none'";
const FEED_HTML: &str = include_str!("feed.html");
const FEED_JS: &str = include_str!("feed.js");

/// The feed runs inside Telegram (and is framed by Telegram Web), loads Telegram's SDK and
/// renders crawled text: own scripts plus telegram.org only, no inline script.
const FEED_CSP: &str = "default-src 'none'; script-src 'self' https://telegram.org; style-src 'self' 'unsafe-inline'; \
    connect-src 'self'; img-src 'self' data: https:; base-uri 'none'; form-action 'none'";

/// Signed Mini App data older than this is rejected.
const WEBAPP_INIT_MAX_AGE_SECS: i64 = 24 * 3600;

#[derive(Clone)]
pub struct AdminState {
    pub config: AppConfig,
    pub engine: Arc<SearchEngine>,
    pub crawler: Arc<ThreeChannelCrawler>,
}

pub fn build_admin_router(state: AdminState) -> Router {
    Router::new()
        .route("/", get(serve_dashboard))
        .route("/admin/admin.css", get(serve_dashboard_css))
        .route("/admin/admin.js", get(serve_dashboard_js))
        .route("/feed", get(serve_feed_app))
        .route("/feed.js", get(serve_feed_js))
        .route("/api/feed", get(get_feed_timeline))
        .route("/api/feed/like", post(like_feed_item))
        .route("/api/health", get(health_check))
        .route("/api/metrics", get(get_metrics))
        .route("/api/weights", get(get_weights).put(update_weights))
        .route("/api/search/explain", post(explain_search))
        .route("/api/tgcred/recompute", post(trigger_tgcred))
        .route("/api/crawler/accounts", get(list_accounts))
        .route("/api/crawler/queue", get(list_queue))
        .route("/api/crawler/submit", post(submit_crawl))
        .route("/api/ads", get(list_ads).post(create_ad))
        .route("/api/blacklist", get(list_blacklist).post(add_blacklist))
        .route("/api/payments/usdt-webhook", post(usdt_deposit_webhook))
        .merge(console::console_routes(state.clone()))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

pub async fn run_admin_server(state: AdminState) -> Result<()> {
    let bind_addr = state.config.admin_bind_addr.clone();
    let app = build_admin_router(state);
    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .map_err(|e| SousouError::Internal(format!("bind admin {bind_addr} failed: {e}")))?;
    info!("Web Admin & White-box Explain Console listening at http://{bind_addr}");
    axum::serve(listener, app)
        .await
        .map_err(|e| SousouError::Internal(format!("admin server error: {e}")))?;
    Ok(())
}

fn check_admin_token(headers: &HeaderMap, expected: &str) -> std::result::Result<(), (StatusCode, Json<serde_json::Value>)> {
    if expected.is_empty() {
        return Ok(());
    }
    let provided = headers
        .get("x-admin-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if token_matches(provided, expected) {
        Ok(())
    } else {
        Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid or missing x-admin-token" })),
        ))
    }
}

/// Constant-time secret comparison. An empty `expected` disables the check (local dev only).
pub(crate) fn token_matches(provided: &str, expected: &str) -> bool {
    if expected.is_empty() {
        return true;
    }
    let (a, b) = (provided.as_bytes(), expected.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Rejects weights that would break ranking (NaN, negative, absurd magnitudes).
fn validate_weights(w: &RankingWeights) -> std::result::Result<(), String> {
    let floats = [
        ("bm25_weight", w.bm25_weight),
        ("vector_weight", w.vector_weight),
        ("tgcred_weight", w.tgcred_weight),
        ("video_quality_weight", w.video_quality_weight),
        ("engagement_weight", w.engagement_weight),
        ("quality_weight", w.quality_weight),
        ("adult_interest_weight", w.adult_interest_weight),
        ("freshness_weight", w.freshness_weight),
        ("bayesian_ctr_weight", w.bayesian_ctr_weight),
        ("user_affinity_weight", w.user_affinity_weight),
        ("media_code_exact_boost", w.media_code_exact_boost),
        ("bait_clip_penalty", w.bait_clip_penalty),
        ("impersonation_scam_penalty", w.impersonation_scam_penalty),
    ];
    for (name, v) in floats {
        if !v.is_finite() || !(0.0..=5.0).contains(&v) {
            return Err(format!("{name} must be within 0..=5"));
        }
    }
    if !(0.0..=1.0).contains(&w.min_relative_bm25) || !(0.0..=1.0).contains(&w.min_vector_similarity) {
        return Err("relevance thresholds must be within 0..=1".into());
    }
    if w.simhash_hamming_threshold > 64 {
        return Err("simhash_hamming_threshold must be <= 64".into());
    }
    if !(1..=20).contains(&w.max_per_peer_per_page) {
        return Err("max_per_peer_per_page must be within 1..=20".into());
    }
    if !w.freshness_half_life_hours.is_finite() || w.freshness_half_life_hours <= 0.0 {
        return Err("freshness_half_life_hours must be positive".into());
    }
    Ok(())
}

async fn serve_dashboard() -> impl IntoResponse {
    (
        [
            (header::CONTENT_SECURITY_POLICY, DASHBOARD_CSP),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        Html(DASHBOARD_HTML),
    )
}

async fn serve_dashboard_css() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        DASHBOARD_CSS,
    )
}

async fn serve_dashboard_js() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        DASHBOARD_JS,
    )
}

async fn serve_feed_app() -> impl IntoResponse {
    (
        [
            (header::CONTENT_SECURITY_POLICY, FEED_CSP),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        Html(FEED_HTML),
    )
}

async fn serve_feed_js() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        FEED_JS,
    )
}

/// The Telegram user behind a Mini App request, only if its signed `initData` verifies
/// against one of our bot tokens. Never trust an id the page sends by itself.
fn webapp_user(headers: &HeaderMap, config: &AppConfig) -> Option<i64> {
    let init_data = headers.get("x-telegram-init-data")?.to_str().ok()?;
    let tokens: Vec<&str> = config.bot_endpoints.iter().map(|b| b.token.as_str()).collect();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    webapp_auth::verify_init_data(init_data, &tokens, now, WEBAPP_INIT_MAX_AGE_SECS).map(|u| u.id)
}

#[derive(Deserialize)]
pub struct FeedQueryParams {
    pub tab: Option<String>,
}

async fn get_feed_timeline(
    headers: HeaderMap,
    State(st): State<AdminState>,
    UrlQuery(params): UrlQuery<FeedQueryParams>,
) -> impl IntoResponse {
    let tab = params.tab.as_deref().unwrap_or("foryou");
    let uid = webapp_user(&headers, &st.config);
    let req = match tab {
        "video" => SearchRequest {
            raw_query: "高清 中字 视频 实战 正片".to_string(),
            category_filter: Some(DocKind::Video),
            video_filter: VideoSubFilter::LongForm15m,
            sort_mode: SortMode::Relevance,
            page: 1,
            page_size: 20,
            tg_user_id: uid,
            bot_profile: BotProfileMode::FullAccess,
            ..Default::default()
        },
        "hot" => SearchRequest {
            raw_query: "Web3 量化 高清 指南 频道".to_string(),
            sort_mode: SortMode::Popular,
            page: 1,
            page_size: 20,
            tg_user_id: uid,
            bot_profile: BotProfileMode::FullAccess,
            ..Default::default()
        },
        _ => {
            let mut seed_terms = String::from("高清 正片 Web3 量化 Rust 指南");
            if let Some(uid) = uid {
                if let Ok(recent) = st.engine.storage.get_user_recent_queries(uid, 4).await {
                    if !recent.is_empty() {
                        seed_terms = format!("{} {}", recent.join(" "), seed_terms);
                    }
                }
            }
            SearchRequest {
                raw_query: seed_terms,
                sort_mode: SortMode::Relevance,
                page: 1,
                page_size: 20,
                tg_user_id: uid,
                bot_profile: BotProfileMode::FullAccess,
                ..Default::default()
            }
        }
    };

    match st.engine.search(req).await {
        Ok(resp) => (
            StatusCode::OK,
            Json(json!({
                "tab": tab,
                "promoted": resp.top_ad,
                "items": resp.hits,
            })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        ),
    }
}

#[derive(Deserialize)]
pub struct FeedLikeReq {
    pub doc_id: String,
    pub doc_kind: String,
}

async fn like_feed_item(
    headers: HeaderMap,
    State(st): State<AdminState>,
    Json(body): Json<FeedLikeReq>,
) -> impl IntoResponse {
    // Likes feed the click-through signal used for ranking, so anonymous or forged
    // callers must not be able to pump them.
    let Some(uid) = webapp_user(&headers, &st.config) else {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "open the feed inside Telegram" })));
    };
    let kind = DocKind::from_str_lossy(&body.doc_kind).unwrap_or(DocKind::Video);
    let _ = st.engine.storage.record_click(&body.doc_id, Some(uid), kind).await;
    (StatusCode::OK, Json(json!({ "liked": true })))
}

async fn health_check() -> impl IntoResponse {
    Json(json!({ "status": "ok", "service": "sousou-hybrid-search" }))
}

async fn get_metrics(State(st): State<AdminState>) -> impl IntoResponse {
    match st.engine.storage.get_metrics().await {
        Ok(m) => (StatusCode::OK, Json(json!(m))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))),
    }
}

async fn get_weights(State(st): State<AdminState>) -> impl IntoResponse {
    let w = st.engine.weights.read().clone();
    Json(w)
}

async fn update_weights(
    headers: HeaderMap,
    State(st): State<AdminState>,
    Json(new_weights): Json<RankingWeights>,
) -> impl IntoResponse {
    if let Err(resp) = check_admin_token(&headers, &st.config.admin_api_token) {
        return resp;
    }
    if let Err(msg) = validate_weights(&new_weights) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg })));
    }
    if let Err(e) = st.engine.update_weights(new_weights.clone()).await {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() })));
    }
    let _ = st
        .engine
        .storage
        .append_audit_log("weights.update", "ranking_weights", &json!(new_weights))
        .await;
    info!("Hot-reloaded and persisted RankingWeights via Admin API");
    (StatusCode::OK, Json(json!({ "updated": true, "persisted": true, "weights": new_weights })))
}

#[derive(Deserialize)]
pub struct ExplainReq {
    pub query: String,
    pub category: Option<String>,
    pub video_filter: Option<String>,
    pub bot_profile: Option<String>,
}

async fn explain_search(
    State(st): State<AdminState>,
    Json(body): Json<ExplainReq>,
) -> impl IntoResponse {
    let profile = match body.bot_profile.as_deref() {
        Some("safe_ios") => BotProfileMode::SafeIos,
        _ => BotProfileMode::FullAccess,
    };
    let req = SearchRequest {
        raw_query: body.query,
        category_filter: body.category.as_deref().and_then(DocKind::from_str_lossy),
        video_filter: body
            .video_filter
            .as_deref()
            .map(VideoSubFilter::from_code)
            .unwrap_or(VideoSubFilter::All),
        sort_mode: SortMode::Relevance,
        page: 1,
        page_size: 15,
        tg_user_id: None,
        source_group_id: None,
        bot_profile: profile,
        explain: true,
    };

    match st.engine.search(req).await {
        Ok(resp) => (StatusCode::OK, Json(json!(resp))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))),
    }
}

async fn trigger_tgcred(headers: HeaderMap, State(st): State<AdminState>) -> impl IntoResponse {
    if let Err(resp) = check_admin_token(&headers, &st.config.admin_api_token) {
        return resp;
    }
    match st.engine.recompute_tgcred_graph().await {
        Ok(updated) => (StatusCode::OK, Json(json!({ "recomputed_peers": updated }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))),
    }
}

async fn list_accounts(headers: HeaderMap, State(st): State<AdminState>) -> impl IntoResponse {
    if let Err(resp) = check_admin_token(&headers, &st.config.admin_api_token) {
        return resp;
    }
    let list = st.engine.storage.list_crawler_accounts().await.unwrap_or_default();
    (StatusCode::OK, Json(json!(list)))
}

async fn list_queue(headers: HeaderMap, State(st): State<AdminState>) -> impl IntoResponse {
    if let Err(resp) = check_admin_token(&headers, &st.config.admin_api_token) {
        return resp;
    }
    let list = st.engine.storage.list_submissions(50).await.unwrap_or_default();
    (StatusCode::OK, Json(json!(list)))
}

#[derive(Deserialize)]
pub struct SubmitCrawlReq {
    pub target: String,
    pub crawl_now: Option<bool>,
}

async fn submit_crawl(
    headers: HeaderMap,
    State(st): State<AdminState>,
    Json(req): Json<SubmitCrawlReq>,
) -> impl IntoResponse {
    if let Err(resp) = check_admin_token(&headers, &st.config.admin_api_token) {
        return resp;
    }
    // While crawling is paused an immediate crawl is queued like any other submission.
    if req.crawl_now.unwrap_or(false) && st.config.crawler_enabled {
        match st.crawler.process_target(&req.target).await {
            Ok(indexed) => return (StatusCode::OK, Json(json!({ "mode": "immediate", "indexed": indexed }))),
            Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))),
        }
    }

    let Some(parsed) = SnowballTarget::parse_single(&req.target) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid target format" })));
    };
    let queued = st
        .engine
        .storage
        .enqueue_crawl_task(parsed.to_crawl_task("admin", 95, None))
        .await
        .unwrap_or(false);
    (StatusCode::OK, Json(json!({ "mode": "queued", "enqueued": queued })))
}

async fn list_ads(headers: HeaderMap, State(st): State<AdminState>) -> impl IntoResponse {
    if let Err(resp) = check_admin_token(&headers, &st.config.admin_api_token) {
        return resp;
    }
    let ads = st.engine.storage.list_active_ads(true).await.unwrap_or_default();
    (StatusCode::OK, Json(json!(ads)))
}

async fn create_ad(
    headers: HeaderMap,
    State(st): State<AdminState>,
    Json(ad): Json<AdCampaign>,
) -> impl IntoResponse {
    if let Err(resp) = check_admin_token(&headers, &st.config.admin_api_token) {
        return resp;
    }
    match st.engine.storage.create_ad_campaign(ad).await {
        Ok(id) => (StatusCode::OK, Json(json!({ "campaign_id": id }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))),
    }
}

#[derive(Deserialize)]
pub struct BlacklistReq {
    pub rule_type: String,
    pub pattern: String,
    pub reason: String,
}

async fn list_blacklist(headers: HeaderMap, State(st): State<AdminState>) -> impl IntoResponse {
    if let Err(resp) = check_admin_token(&headers, &st.config.admin_api_token) {
        return resp;
    }
    let rules = st.engine.storage.list_blacklist_rules().await.unwrap_or_default();
    (StatusCode::OK, Json(json!(rules)))
}

async fn add_blacklist(
    headers: HeaderMap,
    State(st): State<AdminState>,
    Json(req): Json<BlacklistReq>,
) -> impl IntoResponse {
    if let Err(resp) = check_admin_token(&headers, &st.config.admin_api_token) {
        return resp;
    }
    match st
        .engine
        .storage
        .add_blacklist_rule(&req.rule_type, &req.pattern, &req.reason)
        .await
    {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))),
    }
}

#[derive(Deserialize, Serialize)]
pub struct UsdtWebhookPayload {
    pub secret: String,
    pub tx_hash: String,
    pub tg_user_id: i64,
    pub amount_usdt_cents: i64,
    pub chain: String, // "TRC20" | "TON"
}

async fn usdt_deposit_webhook(
    State(st): State<AdminState>,
    Json(payload): Json<UsdtWebhookPayload>,
) -> impl IntoResponse {
    if payload.secret != st.config.payment_webhook_secret {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "invalid webhook secret" })));
    }
    if payload.amount_usdt_cents <= 0 || payload.tx_hash.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "amount_usdt_cents must be positive and tx_hash non-empty" })),
        );
    }
    match st
        .engine
        .storage
        .credit_ad_wallet(
            payload.tg_user_id,
            payload.amount_usdt_cents,
            &payload.tx_hash,
            &format!("{} recharge", payload.chain),
        )
        .await
    {
        Ok(wallet) => (StatusCode::OK, Json(json!({ "credited": true, "wallet": wallet }))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))),
    }
}
