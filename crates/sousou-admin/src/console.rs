//! Admin console API (`/api/admin/*`): ad review, wallet ledger, withdrawals,
//! moderation (reports, takedown, peers, blacklist), analytics and audit trail.
//! Every route here sits behind [`require_admin`].

use crate::AdminState;
use axum::{
    extract::{Path, Query, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sousou_algo::{keywords, SafetySentinel};
use sousou_core::*;
use tracing::info;

/// Upper bound for a single manual wallet adjustment ($100k), a guard against typos.
const MAX_ADJUST_CENTS: i64 = 10_000_000;

pub fn console_routes(state: AdminState) -> Router<AdminState> {
    Router::new()
        .route("/api/admin/overview", get(overview))
        .route("/api/admin/ads", get(list_ads))
        .route("/api/admin/ads/{id}/review", post(review_ad))
        .route("/api/admin/ads/{id}/active", post(set_ad_active))
        .route("/api/admin/wallets", get(list_wallets))
        .route("/api/admin/wallets/{uid}", get(wallet_detail))
        .route("/api/admin/wallets/{uid}/adjust", post(adjust_wallet))
        .route("/api/admin/transactions", get(list_transactions))
        .route("/api/admin/withdrawals", get(list_withdrawals))
        .route("/api/admin/withdrawals/{id}/paid", post(mark_withdrawal_paid))
        .route("/api/admin/withdrawals/{id}/reject", post(reject_withdrawal))
        .route("/api/admin/reports", get(list_reports))
        .route("/api/admin/reports/{id}/resolve", post(resolve_report))
        .route("/api/admin/takedown", post(takedown))
        .route("/api/admin/peers", get(list_peers))
        .route("/api/admin/peers/{id}/review", post(review_peer))
        .route("/api/admin/curation/rereview", post(start_rereview))
        .route("/api/admin/vectors/rebuild", post(start_vector_rebuild))
        .route("/api/admin/seeds", post(import_seeds))
        .route("/api/admin/keywords", get(list_keywords))
        .route("/api/admin/keywords/test", post(test_keywords))
        .route("/api/admin/keywords/{id}", axum::routing::put(update_keywords))
        .route("/api/admin/keywords/{id}/reset", post(reset_keywords))
        .route("/api/admin/blacklist/{id}", delete(remove_blacklist_rule))
        .route("/api/admin/analytics", get(analytics))
        .route("/api/admin/audit", get(audit_log))
        .route_layer(middleware::from_fn_with_state(state, require_admin))
}

/// Rejects requests without the correct `x-admin-token` header.
pub async fn require_admin(State(st): State<AdminState>, req: Request, next: Next) -> Response {
    let provided = req
        .headers()
        .get("x-admin-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if crate::token_matches(provided, &st.config.admin_api_token) {
        next.run(req).await
    } else {
        ApiError::new(StatusCode::UNAUTHORIZED, "invalid or missing x-admin-token").into_response()
    }
}

// ----------------------------------------------------------------------------
// Errors
// ----------------------------------------------------------------------------

pub struct ApiError {
    status: StatusCode,
    body: Value,
}

impl ApiError {
    fn new(status: StatusCode, msg: impl Into<String>) -> Self {
        Self {
            status,
            body: json!({ "error": msg.into() }),
        }
    }

    fn bad_request(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, msg)
    }

    fn not_found(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, msg)
    }
}

impl From<SousouError> for ApiError {
    fn from(e: SousouError) -> Self {
        match e {
            SousouError::NotFound(m) => Self::not_found(m),
            SousouError::InsufficientBalance { required, available } => Self {
                status: StatusCode::CONFLICT,
                body: json!({
                    "error": "insufficient balance",
                    "required_cents": required,
                    "available_cents": available,
                }),
            },
            other => Self::new(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

type ApiResult = std::result::Result<Json<Value>, ApiError>;

async fn audit(st: &AdminState, action: &str, target: &str, detail: Value) {
    if let Err(e) = st.engine.storage.append_audit_log(action, target, &detail).await {
        tracing::warn!("audit log write failed for {action} {target}: {e}");
    }
    info!(action, target, "admin action");
}

fn clamp_limit(limit: Option<usize>, default: usize, max: usize) -> usize {
    limit.unwrap_or(default).clamp(1, max)
}

/// `"all"` or empty means no filter.
fn status_filter(status: &Option<String>) -> Option<&str> {
    status.as_deref().map(str::trim).filter(|s| !s.is_empty() && *s != "all")
}

// ----------------------------------------------------------------------------
// Overview
// ----------------------------------------------------------------------------

async fn overview(State(st): State<AdminState>) -> ApiResult {
    let metrics = st.engine.storage.get_metrics().await?;
    let finance = st.engine.storage.finance_summary().await?;
    Ok(Json(json!({
        "metrics": metrics,
        "finance": finance,
        "jobs": sousou_core::heartbeat::snapshot(),
        "bots": st.config.bot_endpoints.iter().map(|b| json!({
            "username": b.username,
            "mode": format!("{:?}", b.profile_mode),
        })).collect::<Vec<_>>(),
    })))
}

// ----------------------------------------------------------------------------
// Ads
// ----------------------------------------------------------------------------

#[derive(Deserialize)]
struct ListParams {
    status: Option<String>,
    limit: Option<usize>,
}

async fn list_ads(State(st): State<AdminState>, Query(p): Query<ListParams>) -> ApiResult {
    let ads = st
        .engine
        .storage
        .list_ads_admin(status_filter(&p.status), clamp_limit(p.limit, 100, 500))
        .await?;
    Ok(Json(json!(ads)))
}

#[derive(Deserialize)]
struct ReviewAdReq {
    approve: bool,
    #[serde(default)]
    note: String,
}

async fn review_ad(
    State(st): State<AdminState>,
    Path(id): Path<i64>,
    Json(body): Json<ReviewAdReq>,
) -> ApiResult {
    if !body.approve && body.note.trim().is_empty() {
        return Err(ApiError::bad_request("a rejection needs a note for the advertiser"));
    }
    let ad = st
        .engine
        .storage
        .review_ad_campaign(id, body.approve, body.note.trim())
        .await?
        .ok_or_else(|| ApiError::not_found(format!("ad campaign #{id}")))?;
    audit(
        &st,
        if body.approve { "ad.approve" } else { "ad.reject" },
        &format!("ad:{id}"),
        json!({ "note": body.note, "owner_tg_uid": ad.owner_tg_uid }),
    )
    .await;
    Ok(Json(json!(ad)))
}

#[derive(Deserialize)]
struct SetActiveReq {
    active: bool,
}

async fn set_ad_active(
    State(st): State<AdminState>,
    Path(id): Path<i64>,
    Json(body): Json<SetActiveReq>,
) -> ApiResult {
    let ad = st
        .engine
        .storage
        .set_ad_active(id, body.active)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("ad campaign #{id}")))?;
    audit(&st, if body.active { "ad.resume" } else { "ad.pause" }, &format!("ad:{id}"), json!({})).await;
    Ok(Json(json!(ad)))
}

// ----------------------------------------------------------------------------
// Wallets & ledger
// ----------------------------------------------------------------------------

async fn list_wallets(State(st): State<AdminState>, Query(p): Query<ListParams>) -> ApiResult {
    let wallets = st.engine.storage.list_wallets(clamp_limit(p.limit, 100, 500)).await?;
    Ok(Json(json!(wallets)))
}

async fn wallet_detail(State(st): State<AdminState>, Path(uid): Path<i64>) -> ApiResult {
    let wallet = st.engine.storage.get_wallet(uid).await?;
    let transactions = st.engine.storage.list_wallet_transactions(Some(uid), 100).await?;
    let withdrawals = st.engine.storage.list_withdrawals(None, Some(uid), 50).await?;
    Ok(Json(json!({
        "wallet": wallet,
        "transactions": transactions,
        "withdrawals": withdrawals,
    })))
}

#[derive(Deserialize)]
struct AdjustReq {
    balance: BalanceKind,
    /// Signed: positive credits (manual top-up), negative debits.
    amount_cents: i64,
    memo: String,
    /// Client-chosen idempotency key so a double-submitted form applies once.
    request_id: Option<String>,
}

async fn adjust_wallet(
    State(st): State<AdminState>,
    Path(uid): Path<i64>,
    Json(body): Json<AdjustReq>,
) -> ApiResult {
    if body.amount_cents == 0 || body.amount_cents.abs() > MAX_ADJUST_CENTS {
        return Err(ApiError::bad_request(format!(
            "amount_cents must be non-zero and within ±{MAX_ADJUST_CENTS}"
        )));
    }
    let memo = body.memo.trim();
    if memo.is_empty() {
        return Err(ApiError::bad_request("memo is required for manual adjustments"));
    }
    let request_id = body
        .request_id
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty() && r.len() <= 100)
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let tx_id = format!("admin:{request_id}");
    let wallet = st
        .engine
        .storage
        .adjust_wallet(uid, body.balance, body.amount_cents, &tx_id, memo)
        .await?;
    audit(
        &st,
        "wallet.adjust",
        &format!("user:{uid}"),
        json!({
            "balance": body.balance,
            "amount_cents": body.amount_cents,
            "memo": memo,
            "tx_id": tx_id,
        }),
    )
    .await;
    Ok(Json(json!({ "tx_id": tx_id, "wallet": wallet })))
}

#[derive(Deserialize)]
struct TxParams {
    uid: Option<i64>,
    limit: Option<usize>,
}

async fn list_transactions(State(st): State<AdminState>, Query(p): Query<TxParams>) -> ApiResult {
    let txs = st
        .engine
        .storage
        .list_wallet_transactions(p.uid, clamp_limit(p.limit, 100, 1000))
        .await?;
    Ok(Json(json!(txs)))
}

// ----------------------------------------------------------------------------
// Withdrawals
// ----------------------------------------------------------------------------

async fn list_withdrawals(State(st): State<AdminState>, Query(p): Query<ListParams>) -> ApiResult {
    let list = st
        .engine
        .storage
        .list_withdrawals(status_filter(&p.status), None, clamp_limit(p.limit, 100, 500))
        .await?;
    Ok(Json(json!(list)))
}

#[derive(Deserialize)]
struct PaidReq {
    payout_tx_hash: String,
}

async fn mark_withdrawal_paid(
    State(st): State<AdminState>,
    Path(id): Path<i64>,
    Json(body): Json<PaidReq>,
) -> ApiResult {
    let hash = body.payout_tx_hash.trim();
    if hash.is_empty() || hash.len() > 200 {
        return Err(ApiError::bad_request("payout_tx_hash is required"));
    }
    let req = st.engine.storage.complete_withdrawal(id, hash).await?;
    audit(
        &st,
        "withdrawal.paid",
        &format!("withdrawal:{id}"),
        json!({ "payout_tx_hash": hash, "amount_cents": req.amount_cents, "tg_user_id": req.tg_user_id }),
    )
    .await;
    Ok(Json(json!(req)))
}

#[derive(Deserialize)]
struct RejectReq {
    reason: String,
}

async fn reject_withdrawal(
    State(st): State<AdminState>,
    Path(id): Path<i64>,
    Json(body): Json<RejectReq>,
) -> ApiResult {
    let reason = body.reason.trim();
    if reason.is_empty() {
        return Err(ApiError::bad_request("reason is required"));
    }
    let req = st.engine.storage.reject_withdrawal(id, reason).await?;
    audit(
        &st,
        "withdrawal.reject",
        &format!("withdrawal:{id}"),
        json!({ "reason": reason, "refunded_cents": req.amount_cents, "tg_user_id": req.tg_user_id }),
    )
    .await;
    Ok(Json(json!(req)))
}

// ----------------------------------------------------------------------------
// Moderation: reports, takedown, peers, blacklist
// ----------------------------------------------------------------------------

async fn list_reports(State(st): State<AdminState>, Query(p): Query<ListParams>) -> ApiResult {
    let status = match p.status.as_deref() {
        None => Some("open"),
        Some(_) => status_filter(&p.status),
    };
    let reports = st
        .engine
        .storage
        .list_reports(status, clamp_limit(p.limit, 100, 500))
        .await?;
    Ok(Json(json!(reports)))
}

/// What a takedown target string points at.
#[derive(Debug, PartialEq)]
pub enum TakedownTarget {
    PeerId(i64),
    Username(String),
    /// A single message: `t.me/<username>/<message_id>`.
    Message { username: String, message_id: i64 },
}

/// Parses `-100123`, `@name`, `name`, `https://t.me/name`, `t.me/s/name`, `t.me/name/42`.
pub fn parse_takedown_target(raw: &str) -> Option<TakedownTarget> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(id) = t.parse::<i64>() {
        return Some(TakedownTarget::PeerId(id));
    }
    let path = t
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("www.");
    let path = path
        .strip_prefix("t.me/")
        .or_else(|| path.strip_prefix("telegram.me/"))
        .unwrap_or(path);
    let path = path.strip_prefix("s/").unwrap_or(path);
    let path = path.trim_start_matches('@').trim_end_matches('/');
    let mut parts = path.split('/');
    let name = parts.next()?.split('?').next()?;
    let valid_name = name.len() >= 4
        && name.len() <= 32
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid_name {
        return None;
    }
    match parts.next().and_then(|m| m.split('?').next()?.parse::<i64>().ok()) {
        Some(message_id) => Some(TakedownTarget::Message {
            username: name.to_string(),
            message_id,
        }),
        None => Some(TakedownTarget::Username(name.to_string())),
    }
}

#[derive(Deserialize)]
struct TakedownReq {
    #[serde(default)]
    target: String,
    #[serde(default)]
    doc_ids: Vec<String>,
    reason: String,
    /// Also add a blacklist rule so the peer stays out of crawl and search. Default true.
    blacklist: Option<bool>,
}

/// Executes a takedown and returns a JSON summary. Shared by `/takedown` and report resolution.
async fn execute_takedown(
    st: &AdminState,
    target: &str,
    doc_ids: &[String],
    reason: &str,
    blacklist: bool,
) -> std::result::Result<Value, ApiError> {
    let engine = &st.engine;
    if !doc_ids.is_empty() {
        let removed = engine.takedown_documents(doc_ids).await?;
        return Ok(json!({ "scope": "documents", "removed_documents": removed }));
    }
    let parsed = parse_takedown_target(target)
        .ok_or_else(|| ApiError::bad_request(format!("unrecognised takedown target: {target}")))?;
    match parsed {
        TakedownTarget::PeerId(peer_id) => {
            let removed = engine.takedown_peer(peer_id, reason, blacklist).await?;
            Ok(json!({ "scope": "peer", "peer_id": peer_id, "removed_documents": removed }))
        }
        TakedownTarget::Username(username) => {
            match engine.storage.find_peer_by_username(&username).await? {
                Some(peer) => {
                    let removed = engine.takedown_peer(peer.id, reason, blacklist).await?;
                    if blacklist {
                        engine.storage.add_blacklist_rule("username", &username, reason).await?;
                    }
                    Ok(json!({ "scope": "peer", "peer_id": peer.id, "username": username, "removed_documents": removed }))
                }
                None if blacklist => {
                    // Not indexed (yet): pre-emptively block it from ever being served.
                    engine.storage.add_blacklist_rule("username", &username, reason).await?;
                    Ok(json!({ "scope": "username_rule", "username": username, "removed_documents": 0 }))
                }
                None => Err(ApiError::not_found(format!("no indexed peer @{username}"))),
            }
        }
        TakedownTarget::Message { username, message_id } => {
            let peer = engine
                .storage
                .find_peer_by_username(&username)
                .await?
                .ok_or_else(|| ApiError::not_found(format!("no indexed peer @{username}")))?;
            let doc_id = format!("msg:{}:{}", peer.id, message_id);
            let removed = engine.takedown_documents(std::slice::from_ref(&doc_id)).await?;
            Ok(json!({ "scope": "message", "doc_id": doc_id, "removed_documents": removed }))
        }
    }
}

async fn takedown(State(st): State<AdminState>, Json(body): Json<TakedownReq>) -> ApiResult {
    let reason = body.reason.trim();
    if reason.is_empty() {
        return Err(ApiError::bad_request("reason is required"));
    }
    let doc_ids: Vec<String> = body
        .doc_ids
        .iter()
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .collect();
    let summary = execute_takedown(&st, &body.target, &doc_ids, reason, body.blacklist.unwrap_or(true)).await?;
    audit(&st, "content.takedown", body.target.trim(), json!({ "reason": reason, "result": summary })).await;
    Ok(Json(summary))
}

#[derive(Deserialize)]
struct ResolveReportReq {
    /// "dismiss" | "takedown"
    action: String,
    #[serde(default)]
    note: String,
    blacklist: Option<bool>,
}

async fn resolve_report(
    State(st): State<AdminState>,
    Path(id): Path<i64>,
    Json(body): Json<ResolveReportReq>,
) -> ApiResult {
    let note = body.note.trim();
    let (status, takedown) = match body.action.as_str() {
        "dismiss" => ("dismissed", None),
        "takedown" => {
            let report = st
                .engine
                .storage
                .get_report(id)
                .await?
                .ok_or_else(|| ApiError::not_found(format!("report #{id}")))?;
            let reason = if note.is_empty() {
                format!("report #{id}: {}", report.reason)
            } else {
                format!("report #{id}: {note}")
            };
            let summary =
                execute_takedown(&st, &report.target, &[], &reason, body.blacklist.unwrap_or(true)).await?;
            ("resolved", Some(summary))
        }
        other => return Err(ApiError::bad_request(format!("unknown action: {other}"))),
    };
    let resolution = match &takedown {
        Some(summary) => format!("takedown: {summary}{}", if note.is_empty() { String::new() } else { format!(" — {note}") }),
        None => note.to_string(),
    };
    let report = st
        .engine
        .storage
        .resolve_report(id, status, &resolution)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("report #{id}")))?;
    audit(&st, "report.resolve", &format!("report:{id}"), json!({ "status": status, "note": note, "takedown": takedown })).await;
    Ok(Json(json!({ "report": report, "takedown": takedown })))
}

#[derive(Deserialize)]
struct PeerParams {
    q: Option<String>,
    status: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}

async fn list_peers(State(st): State<AdminState>, Query(p): Query<PeerParams>) -> ApiResult {
    let peers = st
        .engine
        .storage
        .search_peers_admin(
            p.q.as_deref(),
            status_filter(&p.status),
            clamp_limit(p.limit, 50, 200),
            p.offset.unwrap_or(0),
        )
        .await?;
    Ok(Json(json!(peers)))
}

#[derive(Deserialize)]
struct ReviewPeerReq {
    approve: bool,
    #[serde(default)]
    note: String,
}

/// Human decision on a channel held by curation (or any indexed peer). Approval makes it
/// searchable and recrawls it so its links are followed; rejection takes it down.
async fn review_peer(
    State(st): State<AdminState>,
    Path(id): Path<i64>,
    Json(body): Json<ReviewPeerReq>,
) -> ApiResult {
    let note = body.note.trim().to_string();
    if !body.approve && note.is_empty() {
        return Err(ApiError::bad_request("a rejection needs a reason"));
    }
    let peer = st
        .engine
        .storage
        .get_peer(id)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("peer {id}")))?;
    st.engine
        .storage
        .record_peer_review(&PeerReview {
            peer_id: id,
            verdict: if body.approve { "accept" } else { "reject" }.into(),
            reason_code: if body.approve { String::new() } else { "admin".into() },
            source: "admin".into(),
            note: note.clone(),
            reviewed_at: chrono::Utc::now(),
        })
        .await?;
    let removed = if body.approve {
        st.engine.storage.set_peer_status(id, "active").await?;
        // Paused crawler: the refresh loop picks the channel up once crawling is back on.
        if let Some(username) = peer.username.clone().filter(|_| st.config.crawler_enabled) {
            let crawler = st.crawler.clone();
            tokio::spawn(async move {
                if let Err(e) = crawler.process_target(&format!("@{username}")).await {
                    tracing::warn!("recrawl after approval of @{username} failed: {e}");
                }
            });
        }
        0
    } else {
        st.engine.takedown_peer(id, &format!("admin: {note}"), true).await?
    };
    audit(
        &st,
        if body.approve { "peer.approve" } else { "peer.reject" },
        &format!("peer:{id}"),
        json!({ "title": peer.title, "username": peer.username, "note": note }),
    )
    .await;
    Ok(Json(json!({ "approved": body.approve, "removed_documents": removed })))
}

// ----------------------------------------------------------------------------
// Prohibited keywords (editable lists behind the safety sentinel and curation)
// ----------------------------------------------------------------------------

fn keywords_payload() -> Value {
    let k = keywords::current();
    json!({
        "categories": keywords::CATEGORIES.iter().map(|c| json!({
            "id": c.id,
            "label": c.label,
            "description": c.description,
            "locked": c.locked,
            "terms": k.get(c.id).cloned().unwrap_or_default(),
        })).collect::<Vec<_>>(),
    })
}

async fn list_keywords() -> ApiResult {
    Ok(Json(keywords_payload()))
}

/// Persists `next`, swaps it in, and audits the diff for one category.
async fn save_keywords(st: &AdminState, id: &str, before: &[String], next: keywords::KeywordSets, action: &str) -> ApiResult {
    let value = serde_json::to_value(&next).map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    st.engine.storage.put_setting(keywords::SETTINGS_KEY, &value).await?;
    let after = next.get(id).cloned().unwrap_or_default();
    keywords::replace(next);
    let added: Vec<&String> = after.iter().filter(|t| !before.contains(t)).collect();
    let removed: Vec<&String> = before.iter().filter(|t| !after.contains(t)).collect();
    audit(st, action, &format!("keywords:{id}"), json!({ "added": added, "removed": removed })).await;
    Ok(Json(keywords_payload()))
}

#[derive(Deserialize)]
struct UpdateKeywordsReq {
    terms: Vec<String>,
}

async fn update_keywords(
    State(st): State<AdminState>,
    Path(id): Path<String>,
    Json(body): Json<UpdateKeywordsReq>,
) -> ApiResult {
    let current = keywords::current();
    let before = current.get(&id).cloned().ok_or_else(|| ApiError::not_found(format!("keyword list {id}")))?;
    let mut next = (*current).clone();
    next.set_category(&id, &body.terms).map_err(ApiError::bad_request)?;
    save_keywords(&st, &id, &before, next, "keywords.update").await
}

async fn reset_keywords(State(st): State<AdminState>, Path(id): Path<String>) -> ApiResult {
    let current = keywords::current();
    let before = current.get(&id).cloned().ok_or_else(|| ApiError::not_found(format!("keyword list {id}")))?;
    let defaults = keywords::KeywordSets::default();
    let mut next = (*current).clone();
    next.set_category(&id, defaults.get(&id).expect("known list")).map_err(ApiError::bad_request)?;
    save_keywords(&st, &id, &before, next, "keywords.reset").await
}

#[derive(Deserialize)]
struct TestKeywordsReq {
    text: String,
}

/// Shows which rules a piece of text would trigger, for tuning the lists.
async fn test_keywords(Json(body): Json<TestKeywordsReq>) -> ApiResult {
    use sousou_crawler::curation::{self, LanguageScope, PeerSample, Verdict};
    let text = body.text.chars().take(4000).collect::<String>();
    let as_block = |r: sousou_core::Result<()>| match r {
        Ok(()) => json!({ "blocked": false }),
        Err(e) => json!({ "blocked": true, "reason": e.to_string() }),
    };
    let sample = PeerSample { title: text.clone(), ..Default::default() };
    let verdict = match curation::rule_verdict(&sample, LanguageScope::Any) {
        Verdict::Accept => json!({ "decision": "accept" }),
        Verdict::Reject(reason, note) => json!({ "decision": "reject", "reason": reason.code(), "note": note }),
        Verdict::Review(note) => json!({ "decision": "review", "note": note }),
    };
    Ok(Json(json!({
        "content": as_block(SafetySentinel::check_text(&text)),
        "query": as_block(SafetySentinel::check_query(&text)),
        "age_review": SafetySentinel::needs_age_review(&text),
        "gambling_score": curation::gambling_score(&text),
        "fraud_hits": curation::fraud_hits(&text),
        "channel_verdict": verdict,
    })))
}

static REREVIEW_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static VECTOR_REBUILD_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Deserialize)]
struct SeedImportReq {
    text: String,
    /// Where the list came from ("tgstat", "seed" ...); shown in the crawl queue.
    #[serde(default)]
    source: Option<String>,
}

/// Bulk-queues public usernames found in pasted text (a TGStat ranking page, a list of
/// links). Seeds are ordinary discoveries: the size gate, curation and expansion rules all
/// apply, unlike a single admin "crawl this" which is trusted.
async fn import_seeds(State(st): State<AdminState>, Json(req): Json<SeedImportReq>) -> ApiResult {
    let source = req
        .source
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s.len() <= 20 && s.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
        .filter(|s| !matches!(s.as_str(), "admin" | "user_submit"))
        .unwrap_or_else(|| "seed".to_string());
    let names = sousou_crawler::extract_seed_usernames(&req.text);
    if names.len() > 2000 {
        return Err(ApiError::bad_request("at most 2000 usernames per import"));
    }
    let mut queued = 0usize;
    for name in &names {
        let task = sousou_crawler::SnowballTarget::PublicUsername(name.clone()).to_crawl_task(&source, 60, None);
        if st.engine.storage.enqueue_crawl_task(task).await? {
            queued += 1;
        }
    }
    let detail = json!({ "source": source, "found": names.len(), "queued": queued, "already_known": names.len() - queued });
    audit(&st, "crawler.seed_import", &source, detail.clone()).await;
    Ok(Json(detail))
}

/// Re-embeds the whole index in the background (after switching the embedding model).
async fn start_vector_rebuild(State(st): State<AdminState>) -> ApiResult {
    use std::sync::atomic::Ordering;
    if VECTOR_REBUILD_RUNNING.swap(true, Ordering::SeqCst) {
        return Err(ApiError::new(StatusCode::CONFLICT, "a vector rebuild is already running"));
    }
    audit(&st, "vectors.rebuild.start", "all_documents", json!({})).await;
    let st2 = st.clone();
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        let result = st2.engine.rebuild_vectors().await;
        VECTOR_REBUILD_RUNNING.store(false, Ordering::SeqCst);
        let detail = match result {
            Ok(n) => json!({ "vectors": n, "seconds": started.elapsed().as_secs() }),
            Err(e) => json!({ "error": e.to_string() }),
        };
        audit(&st2, "vectors.rebuild.done", "all_documents", detail).await;
    });
    Ok(Json(json!({ "started": true })))
}

#[derive(Deserialize, Default)]
struct RereviewReq {
    /// Ask the AI reviewer again even for peers it accepted before.
    #[serde(default)]
    fresh_ai: bool,
}

/// Starts a background curation pass over every indexed peer (one at a time).
async fn start_rereview(State(st): State<AdminState>, body: axum::body::Bytes) -> ApiResult {
    // The body is optional; an empty one (with or without a JSON content type) means defaults.
    let req: RereviewReq = if body.iter().all(u8::is_ascii_whitespace) {
        RereviewReq::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| ApiError::bad_request(format!("invalid body: {e}")))?
    };
    let fresh_ai = req.fresh_ai;
    use std::sync::atomic::Ordering;
    if REREVIEW_RUNNING.swap(true, Ordering::SeqCst) {
        return Err(ApiError::new(StatusCode::CONFLICT, "a curation pass is already running"));
    }
    audit(&st, "curation.rereview.start", "all_peers", json!({ "fresh_ai": fresh_ai })).await;
    let st2 = st.clone();
    tokio::spawn(async move {
        let result = st2.crawler.rereview_all(fresh_ai).await;
        REREVIEW_RUNNING.store(false, Ordering::SeqCst);
        let detail = match result {
            Ok(summary) => json!(summary),
            Err(e) => json!({ "error": e.to_string() }),
        };
        audit(&st2, "curation.rereview.done", "all_peers", detail).await;
    });
    Ok(Json(json!({ "started": true })))
}

async fn remove_blacklist_rule(State(st): State<AdminState>, Path(id): Path<i64>) -> ApiResult {
    if !st.engine.storage.remove_blacklist_rule(id).await? {
        return Err(ApiError::not_found(format!("blacklist rule #{id}")));
    }
    audit(&st, "blacklist.remove", &format!("rule:{id}"), json!({})).await;
    Ok(Json(json!({ "removed": true })))
}

// ----------------------------------------------------------------------------
// Analytics & audit
// ----------------------------------------------------------------------------

#[derive(Deserialize)]
struct AnalyticsParams {
    days: Option<u32>,
    top: Option<usize>,
}

async fn analytics(State(st): State<AdminState>, Query(p): Query<AnalyticsParams>) -> ApiResult {
    let report = st
        .engine
        .storage
        .query_analytics(p.days.unwrap_or(7), clamp_limit(p.top, 30, 200))
        .await?;
    Ok(Json(json!(report)))
}

async fn audit_log(State(st): State<AdminState>, Query(p): Query<ListParams>) -> ApiResult {
    let entries = st.engine.storage.list_audit_log(clamp_limit(p.limit, 100, 1000)).await?;
    Ok(Json(json!(entries)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_takedown_targets() {
        assert_eq!(parse_takedown_target("-1001234"), Some(TakedownTarget::PeerId(-1001234)));
        assert_eq!(parse_takedown_target("@spam_chan"), Some(TakedownTarget::Username("spam_chan".into())));
        assert_eq!(
            parse_takedown_target("https://t.me/spam_chan"),
            Some(TakedownTarget::Username("spam_chan".into()))
        );
        assert_eq!(
            parse_takedown_target("t.me/s/spam_chan/"),
            Some(TakedownTarget::Username("spam_chan".into()))
        );
        assert_eq!(
            parse_takedown_target("https://t.me/spam_chan/42?single"),
            Some(TakedownTarget::Message { username: "spam_chan".into(), message_id: 42 })
        );
        assert_eq!(parse_takedown_target("not a target!"), None);
        assert_eq!(parse_takedown_target(""), None);
    }
}
