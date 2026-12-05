use chrono::{Duration, Utc};
use grammers_client::Client;
use grammers_mtsender::{InvocationError, SenderPool};
use grammers_session::storages::MemorySession;
use grammers_session::types::{DcOption, PeerId, PeerInfo, UpdatesState};
use grammers_session::SessionData;
use grammers_tl_types as tl;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sousou_core::*;
use std::collections::HashMap;
use std::path::Path;

#[derive(Serialize, Deserialize)]
struct PersistedSessionJson {
    home_dc: i32,
    #[serde(default)]
    dc_options: HashMap<i32, DcOption>,
    #[serde(default)]
    peer_infos: HashMap<PeerId, PeerInfo>,
    #[serde(default)]
    updates_state: UpdatesState,
}
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tracing::{info, warn};

pub struct ActiveMtprotoSlot {
    pub meta: CrawlerAccount,
    pub client: Client,
    /// UTC day the daily counters below belong to; they reset when the day changes.
    counters_day: chrono::NaiveDate,
    similar_calls_today: u32,
    last_similar_call: Option<std::time::Instant>,
}

impl ActiveMtprotoSlot {
    fn roll_day(&mut self) {
        let today = Utc::now().date_naive();
        if self.counters_day != today {
            self.counters_day = today;
            self.similar_calls_today = 0;
            self.meta.daily_joins = 0;
        }
    }
}

/// Minimum spacing between two similar-channel lookups on one account.
const SIMILAR_CALL_SPACING: std::time::Duration = std::time::Duration::from_secs(20);
/// A channel's recommendations are looked up at most once per this window.
const SIMILAR_REFRESH: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

/// Manages Channel 2 (MTProto joinless public enrichment + `getChannelRecommendations` fission)
/// and Channel 3 (`<450` watermark private group resident pool with automatic dead-group eviction).
pub struct MtprotoAccountPool {
    api_id: i32,
    private_group_limit: i32,
    slots: RwLock<Vec<Arc<RwLock<ActiveMtprotoSlot>>>>,
    rr_cursor: AtomicUsize,
    storage: Arc<dyn StorageRepository>,
    similar_daily_cap: u32,
    /// Channels whose recommendations were fetched recently (username -> when).
    similar_done: dashmap::DashMap<String, std::time::Instant>,
}

impl MtprotoAccountPool {
    pub async fn initialize(config: &AppConfig, storage: Arc<dyn StorageRepository>) -> Arc<Self> {
        let pool = Arc::new(Self {
            api_id: config.tg_api_id,
            private_group_limit: config.crawler_private_group_limit,
            slots: RwLock::new(Vec::new()),
            rr_cursor: AtomicUsize::new(0),
            storage,
            similar_daily_cap: std::env::var("CRAWLER_SIMILAR_DAILY_CAP")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(200),
            similar_done: dashmap::DashMap::new(),
        });

        if config.tg_api_id > 0 && !config.tg_sessions_json.trim().is_empty() {
            // One exported session object, or an array of them.
            let parsed: Vec<serde_json::Value> = match serde_json::from_str::<serde_json::Value>(&config.tg_sessions_json) {
                Ok(serde_json::Value::Array(items)) => items,
                Ok(v) => vec![v],
                Err(e) => {
                    warn!("TG_SESSIONS_JSON is not valid JSON: {e}");
                    Vec::new()
                }
            };
            for (i, value) in parsed.into_iter().enumerate() {
                match serde_json::from_value::<PersistedSessionJson>(value) {
                    Ok(session) => {
                        if let Err(e) = pool.load_session(session, format!("env_{}", i + 1), "TG_SESSIONS_JSON".into()).await {
                            warn!("could not load MTProto session #{} from TG_SESSIONS_JSON: {e}", i + 1);
                        }
                    }
                    Err(e) => warn!("TG_SESSIONS_JSON entry #{} is not an exported session: {e}", i + 1),
                }
            }
        }
        if config.tg_api_id > 0 && Path::new(&config.tg_sessions_dir).exists() {
            if let Ok(entries) = std::fs::read_dir(&config.tg_sessions_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|s| s.to_str()) == Some("json") {
                        let _ = pool.load_session_file(&path).await;
                    }
                }
            }
        }
        pool
    }

    pub async fn load_session_file(&self, path: &Path) -> Result<()> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| SousouError::Crawler(format!("read session json failed: {e}")))?;
        let parsed: PersistedSessionJson = serde_json::from_str(&raw)
            .map_err(|e| SousouError::Crawler(format!("parse session json failed: {e}")))?;
        let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or("mtproto_0").to_string();
        self.load_session(parsed, id, path.display().to_string()).await
    }

    async fn load_session(&self, parsed: PersistedSessionJson, id: String, source: String) -> Result<()> {
        if !parsed.dc_options.values().any(|dc| dc.auth_key.is_some()) {
            return Err(SousouError::Crawler(format!("session '{id}' has no auth key: export it again with mtproto-login")));
        }
        let mut session_data = SessionData::default();
        session_data.home_dc = parsed.home_dc;
        if !parsed.dc_options.is_empty() {
            session_data.dc_options = parsed.dc_options;
        }
        session_data.peer_infos = parsed.peer_infos;
        session_data.updates_state = parsed.updates_state;

        let mem_session = Arc::new(MemorySession::default());
        let _ = session_data.import_to(mem_session.as_ref()).await;

        let sender_pool = SenderPool::new(mem_session, self.api_id);
        let client = Client::new(sender_pool.handle);
        tokio::spawn(sender_pool.runner.run());

        let meta = CrawlerAccount {
            id: id.clone(),
            phone_masked: format!("session:{id}"),
            session_path: source,
            proxy_url: None,
            status: "healthy".to_string(),
            flood_wait_until: None,
            joined_groups_count: 0,
            daily_joins: 0,
            total_crawled: 0,
            health_score: 100.0,
        };
        let _ = self.storage.upsert_crawler_account(&meta).await;
        self.slots
            .write()
            .push(Arc::new(RwLock::new(ActiveMtprotoSlot {
                meta,
                client,
                counters_day: Utc::now().date_naive(),
                similar_calls_today: 0,
                last_similar_call: None,
            })));
        info!("Loaded MTProto crawler session '{}'", id);
        Ok(())
    }

    pub fn active_count(&self) -> usize {
        self.slots.read().len()
    }

    /// Picks an account that may make a similar-channel lookup now: healthy, not in a
    /// flood wait, at least SIMILAR_CALL_SPACING since its last lookup, under the daily cap.
    fn acquire_similar_slot(&self) -> Option<(String, Client)> {
        let slots = self.slots.read();
        let now = Utc::now();
        let len = slots.len();
        if len == 0 {
            return None;
        }
        let start = self.rr_cursor.fetch_add(1, Ordering::Relaxed);
        for offset in 0..len {
            let mut slot = slots[(start + offset) % len].write();
            slot.roll_day();
            if slot.meta.status == "flood_wait" && slot.meta.flood_wait_until.map(|u| now >= u).unwrap_or(true) {
                slot.meta.status = "healthy".to_string();
                slot.meta.flood_wait_until = None;
            }
            let spaced = slot
                .last_similar_call
                .map(|t| t.elapsed() >= SIMILAR_CALL_SPACING)
                .unwrap_or(true);
            if slot.meta.status == "healthy" && spaced && slot.similar_calls_today < self.similar_daily_cap {
                slot.similar_calls_today += 1;
                slot.last_similar_call = Some(std::time::Instant::now());
                slot.meta.total_crawled += 1;
                return Some((slot.meta.id.clone(), slot.client.clone()));
            }
        }
        None
    }

    /// Picks a healthy non-FloodWaiting MTProto client using round-robin scheduling.
    #[allow(dead_code)]
    fn acquire_public_slot(&self) -> Option<(String, Client)> {
        let slots = self.slots.read();
        if slots.is_empty() {
            return None;
        }
        let now = Utc::now();
        let len = slots.len();
        let start = self.rr_cursor.fetch_add(1, Ordering::Relaxed);

        for offset in 0..len {
            let slot_arc = &slots[(start + offset) % len];
            let mut slot = slot_arc.write();
            if slot.meta.status == "flood_wait" {
                if slot.meta.flood_wait_until.map(|u| now >= u).unwrap_or(true) {
                    slot.meta.status = "healthy".to_string();
                    slot.meta.flood_wait_until = None;
                } else {
                    continue;
                }
            }
            if slot.meta.status == "healthy" {
                slot.meta.total_crawled += 1;
                return Some((slot.meta.id.clone(), slot.client.clone()));
            }
        }
        None
    }

    /// Picks an account with `< private_group_limit` (default 450, safely below TG's 500 cap)
    /// for joining high-value private `+invite` groups.
    fn acquire_resident_slot(&self) -> Option<(String, Client)> {
        let slots = self.slots.read();
        let now = Utc::now();
        for slot_arc in slots.iter() {
            let mut slot = slot_arc.write();
            slot.roll_day();
            if slot.meta.status == "healthy"
                && slot.meta.joined_groups_count < self.private_group_limit
                && slot.meta.daily_joins < 15
                && slot.meta.flood_wait_until.map(|u| now >= u).unwrap_or(true)
            {
                slot.meta.joined_groups_count += 1;
                slot.meta.daily_joins += 1;
                return Some((slot.meta.id.clone(), slot.client.clone()));
            }
        }
        None
    }

    fn handle_invocation_error(&self, account_id: &str, err: &InvocationError) {
        let slots = self.slots.read();
        for slot_arc in slots.iter() {
            let mut s = slot_arc.write();
            if s.meta.id == account_id {
                if let InvocationError::Rpc(rpc) = err {
                    // FLOOD_WAIT_X and FLOOD_PREMIUM_WAIT_X both mean "wait X seconds".
                    if rpc.name == "FLOOD_WAIT" || rpc.name == "FLOOD_PREMIUM_WAIT" {
                        let wait_secs = rpc.value.unwrap_or(60) as i64;
                        warn!(
                            "Account {} hit FLOOD_WAIT_{}s; backing off automatically",
                            account_id, wait_secs
                        );
                        s.meta.status = "flood_wait".to_string();
                        s.meta.flood_wait_until = Some(Utc::now() + Duration::seconds(wait_secs + 5));
                        s.meta.health_score = (s.meta.health_score - 5.0).max(10.0);
                    } else if rpc.name.contains("BANNED") || rpc.name.contains("DEACTIVATED") {
                        s.meta.status = "banned".to_string();
                        s.meta.health_score = 0.0;
                    }
                }
                let meta_clone = s.meta.clone();
                let store = self.storage.clone();
                tokio::spawn(async move {
                    let _ = store.upsert_crawler_account(&meta_clone).await;
                });
                break;
            }
        }
    }

    /// Channel 2: Invokes Telegram's native `channels.getChannelRecommendations` API
    /// to discover 10~50 topically similar channels without joining!
    pub async fn fetch_similar_channel_usernames(&self, username: &str) -> Vec<String> {
        let key = username.to_ascii_lowercase();
        if self
            .similar_done
            .get(&key)
            .map(|t| t.elapsed() < SIMILAR_REFRESH)
            .unwrap_or(false)
        {
            return Vec::new();
        }
        // No account free right now (spacing / daily cap / flood wait): skip this time;
        // the 6-hourly refresh crawl of the channel will try again.
        let Some((acc_id, client)) = self.acquire_similar_slot() else {
            return Vec::new();
        };
        self.similar_done.insert(key, std::time::Instant::now());

        let resolved = match client.resolve_username(username).await {
            Ok(Some(peer)) => peer,
            Ok(None) => return Vec::new(),
            Err(e) => {
                self.handle_invocation_error(&acc_id, &e);
                return Vec::new();
            }
        };

        let grammers_client::peer::Peer::Channel(chan) = resolved else {
            return Vec::new();
        };

        let input_channel = tl::enums::InputChannel::Channel(tl::types::InputChannel {
            channel_id: chan.raw.id,
            access_hash: chan.raw.access_hash.unwrap_or(0),
        });

        let req = tl::functions::channels::GetChannelRecommendations {
            channel: Some(input_channel),
        };

        match client.invoke(&req).await {
            Ok(tl::enums::messages::Chats::Chats(chats)) => extract_usernames_from_tl_chats(&chats.chats),
            Ok(tl::enums::messages::Chats::Slice(slice)) => extract_usernames_from_tl_chats(&slice.chats),
            Err(e) => {
                self.handle_invocation_error(&acc_id, &e);
                Vec::new()
            }
        }
    }

    /// Channel 3: Joins a private `+invite` group only when an account has free `<450` quota.
    pub async fn try_join_private_invite(&self, invite_hash: &str) -> Result<Option<(String, TgPeer)>> {
        let Some((acc_id, client)) = self.acquire_resident_slot() else {
            return Ok(None);
        };

        let invite_link = format!("https://t.me/+{invite_hash}");
        match client.accept_invite_link(&invite_link).await {
            Ok(Some(peer)) => {
                let (id, title, ptype) = match &peer {
                    grammers_client::peer::Peer::Channel(c) => {
                        (c.raw.id, c.title().to_string(), "group".to_string())
                    }
                    grammers_client::peer::Peer::Group(g) => (
                        g.id().bare_id().unwrap_or(0),
                        g.title().unwrap_or("Private Group").to_string(),
                        "group".to_string(),
                    ),
                    grammers_client::peer::Peer::User(u) => (
                        u.id().bare_id().unwrap_or(0),
                        u.full_name(),
                        "channel".to_string(),
                    ),
                    other => (
                        other.id().bare_id().unwrap_or(0),
                        other.name().unwrap_or("Community").to_string(),
                        "forum".to_string(),
                    ),
                };
                let tg_peer = TgPeer {
                    id: -id.abs(),
                    username: None,
                    invite_hash: Some(invite_hash.to_string()),
                    peer_type: ptype,
                    title,
                    about: String::new(),
                    member_count: 0,
                    online_count: 0,
                    avg_views: 0.0,
                    active_posters_ratio: 0.0,
                    tgcred_score: 0.15,
                    quality_score: 0.5,
                    impersonation_risk: false,
                    is_nsfw: false,
                    simhash: 0,
                    status: "active".to_string(),
                    resident_account_id: Some(acc_id.clone()),
                    last_crawled_msg_id: 0,
                    last_message_at: Some(Utc::now()),
                    updated_at: Utc::now(),
                };
                Ok(Some((acc_id, tg_peer)))
            }
            Ok(None) => Ok(None),
            Err(e) => {
                self.handle_invocation_error(&acc_id, &e);
                Ok(None)
            }
        }
    }

    /// Reclaims `<500` group slots by automatically leaving dead private groups inactive for N days.
    pub async fn evict_dead_resident_groups(&self, inactive_days: i64) -> Result<usize> {
        let stale = self.storage.find_stale_resident_peers(inactive_days).await?;
        let mut evicted = 0usize;
        for mut peer in stale {
            if let Some(acc_id) = peer.resident_account_id.take() {
                peer.status = "dead".to_string();
                let _ = self.storage.upsert_peer(&peer).await;
                let slots = self.slots.read();
                for s in slots.iter() {
                    let mut guard = s.write();
                    if guard.meta.id == acc_id && guard.meta.joined_groups_count > 0 {
                        guard.meta.joined_groups_count -= 1;
                    }
                }
                evicted += 1;
            }
        }
        Ok(evicted)
    }
}

fn extract_usernames_from_tl_chats(chats: &[tl::enums::Chat]) -> Vec<String> {
    let mut out = Vec::new();
    for chat in chats {
        if let tl::enums::Chat::Channel(c) = chat {
            if let Some(u) = &c.username {
                out.push(u.to_ascii_lowercase());
            }
        }
    }
    out
}
