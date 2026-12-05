use crate::models::BotProfileMode;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::env;
use std::sync::Arc;

/// Hot-reloadable ranking weights (editable live via Web Admin Explain sliders).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankingWeights {
    pub bm25_weight: f64,
    pub vector_weight: f64,
    pub tgcred_weight: f64,
    pub video_quality_weight: f64,
    pub engagement_weight: f64,
    pub freshness_weight: f64,
    pub bayesian_ctr_weight: f64,
    pub user_affinity_weight: f64,
    pub media_code_exact_boost: f64,
    pub bait_clip_penalty: f64,
    pub impersonation_scam_penalty: f64,
    pub simhash_hamming_threshold: u32,
    pub max_per_peer_per_page: usize,
    pub freshness_half_life_hours: f64,
    /// Relevance gate: a lexical match must reach this share of the best match's BM25.
    #[serde(default = "default_min_relative_bm25")]
    pub min_relative_bm25: f64,
    /// Relevance gate: vector-only candidates need at least this cosine similarity. The
    /// hashing fallback embedder never gets near it, so it only admits real semantic hits.
    #[serde(default = "default_min_vector_similarity")]
    pub min_vector_similarity: f64,
    /// Content quality of the channel/group (engagement, reach, activity, substance; see
    /// `sousou_algo::quality`). A small channel read far beyond its subscribers ranks up, a
    /// big channel of bought followers or a dead one ranks down. Replaces the earlier
    /// member-count-only "audience" weight, whose saved value it inherits.
    #[serde(default = "default_quality_weight", alias = "audience_weight")]
    pub quality_weight: f64,
    /// Personal taste for adult content (learned per user): adult results move up for users
    /// who seek them and down for users who never do, by at most this much. Unknown users
    /// and adult searches never push adult results down.
    #[serde(default = "default_adult_interest_weight")]
    pub adult_interest_weight: f64,
}

fn default_adult_interest_weight() -> f64 {
    0.3
}

fn default_quality_weight() -> f64 {
    0.3
}

fn default_min_relative_bm25() -> f64 {
    0.2
}

fn default_min_vector_similarity() -> f64 {
    0.55
}

impl Default for RankingWeights {
    fn default() -> Self {
        Self {
            bm25_weight: 0.30,
            vector_weight: 0.22,
            tgcred_weight: 0.22,
            video_quality_weight: 0.16,
            engagement_weight: 0.10,
            freshness_weight: 0.08,
            bayesian_ctr_weight: 0.10,
            user_affinity_weight: 0.06,
            media_code_exact_boost: 0.65,
            bait_clip_penalty: 0.45,
            impersonation_scam_penalty: 0.42,
            simhash_hamming_threshold: 3,
            max_per_peer_per_page: 2,
            freshness_half_life_hours: 168.0, // 7 days half-life
            min_relative_bm25: default_min_relative_bm25(),
            min_vector_similarity: default_min_vector_similarity(),
            quality_weight: default_quality_weight(),
            adult_interest_weight: default_adult_interest_weight(),
        }
    }
}

pub type SharedWeights = Arc<RwLock<RankingWeights>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbeddingMode {
    LocalOnnx,
    CloudApi,
    HybridHash,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotEndpointConfig {
    pub token: String,
    pub username: String,
    pub profile_mode: BotProfileMode,
    pub companion_bot_username: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub database_url: Option<String>,
    pub redis_url: Option<String>,
    pub qdrant_url: Option<String>,
    pub qdrant_collection: String,
    pub tantivy_index_dir: String,
    pub bot_endpoints: Vec<BotEndpointConfig>,
    pub group_search_prefixes: Vec<String>,
    pub tg_api_id: i32,
    pub tg_api_hash: String,
    pub tg_sessions_dir: String,
    /// Fetch anything at all. Off: the bot, search and admin keep running, nothing is
    /// crawled, and queued crawl tasks wait until it is switched back on.
    pub crawler_enabled: bool,
    pub crawler_concurrency: usize,
    pub crawler_max_history_messages: usize,
    pub crawler_private_group_limit: i32,
    pub crawler_dead_group_days: i64,
    pub crawler_enable_similar_channels: bool,
    /// Let MTProto accounts join private `+invite` groups found while crawling. Off by
    /// default: joins land in the account's chat list and draw spam reports.
    pub crawler_join_private_invites: bool,
    /// MTProto session(s) exported by `mtproto-login`, as JSON (one object or an array),
    /// loaded in addition to files in `tg_sessions_dir`. Lets a session live in an
    /// encrypted platform variable instead of a file on a volume.
    pub tg_sessions_json: String,
    pub embedding_mode: EmbeddingMode,
    pub embedding_model_name: String,
    pub embedding_dim: usize,
    pub embedding_api_base: String,
    pub embedding_api_key: String,
    pub embedding_api_model: String,
    /// Sent as `dimensions` to the embedding API (Matryoshka models such as Qwen3-Embedding
    /// can return shorter vectors). Unset: the model's native size.
    pub embedding_api_dimensions: Option<usize>,
    /// Prepended to search queries only, not to indexed documents (instruction-tuned
    /// embedders such as Qwen3-Embedding separate relevant from unrelated far better).
    pub embedding_query_instruction: String,
    pub uv_reward_cents_per_search: i64,
    pub ad_click_share_ratio: f64,
    pub payment_webhook_secret: String,
    pub public_base_url: Option<String>,
    pub admin_bind_addr: String,
    pub admin_api_token: String,
    pub tgcred_recompute_interval_secs: u64,
    /// Seed the built-in showcase channels/posts on an empty store. Defaults to on only
    /// for the embedded in-memory mode (no DATABASE_URL): the demo usernames are made up
    /// and may belong to unrelated real Telegram channels, so they must not reach a
    /// production index unless explicitly requested with SEED_DEMO_DATA=true.
    pub seed_demo_data: bool,
    /// Re-crawl public channels after this many hours to pick up new posts and links.
    pub crawler_refresh_hours: i64,
    /// Smallest group-owner earnings withdrawal accepted by `/withdraw` (cents).
    pub withdraw_min_cents: i64,
    pub weights: SharedWeights,
}

impl AppConfig {
    pub fn from_env() -> Self {
        let _ = dotenvy::dotenv();

        let companion_default = env::var("COMPANION_VIDEO_BOT_USERNAME")
            .ok()
            .filter(|s| !s.trim().is_empty());

        let mut bot_endpoints = Vec::new();
        if let Ok(matrix) = env::var("BOT_MATRIX_CONFIG") {
            for entry in matrix.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let parts: Vec<&str> = entry.split('|').collect();
                if parts.len() >= 2 {
                    let mode = match parts.get(2).copied().unwrap_or("full_access") {
                        "safe_ios" => BotProfileMode::SafeIos,
                        _ => BotProfileMode::FullAccess,
                    };
                    bot_endpoints.push(BotEndpointConfig {
                        token: parts[0].trim().to_string(),
                        username: parts[1].trim().trim_start_matches('@').to_string(),
                        profile_mode: mode,
                        companion_bot_username: companion_default.clone(),
                    });
                }
            }
        }
        if bot_endpoints.is_empty() {
            if let Ok(token) = env::var("TELOXIDE_TOKEN") {
                if !token.trim().is_empty() {
                    let username = env::var("BOT_USERNAME")
                        .unwrap_or_else(|_| "sousou_search_bot".to_string());
                    bot_endpoints.push(BotEndpointConfig {
                        token,
                        username,
                        profile_mode: BotProfileMode::FullAccess,
                        companion_bot_username: companion_default,
                    });
                }
            }
        }

        let embedding_mode = match env::var("EMBEDDING_MODE")
            .unwrap_or_else(|_| "hybrid_hash".to_string())
            .to_ascii_lowercase()
            .as_str()
        {
            "local_onnx" => EmbeddingMode::LocalOnnx,
            "cloud_api" => EmbeddingMode::CloudApi,
            _ => EmbeddingMode::HybridHash,
        };

        let mut weights = RankingWeights::default();
        if let Ok(v) = env::var("RANKER_BM25_WEIGHT") {
            if let Ok(f) = v.parse() {
                weights.bm25_weight = f;
            }
        }
        if let Ok(v) = env::var("RANKER_VECTOR_WEIGHT") {
            if let Ok(f) = v.parse() {
                weights.vector_weight = f;
            }
        }
        if let Ok(v) = env::var("RANKER_TGCRED_WEIGHT") {
            if let Ok(f) = v.parse() {
                weights.tgcred_weight = f;
            }
        }
        if let Ok(v) = env::var("RANKER_VIDEO_QUALITY_WEIGHT") {
            if let Ok(f) = v.parse() {
                weights.video_quality_weight = f;
            }
        }
        if let Ok(v) = env::var("RANKER_BAIT_PENALTY") {
            if let Ok(f) = v.parse() {
                weights.bait_clip_penalty = f;
            }
        }

        let prefixes = env::var("GROUP_SEARCH_PREFIXES")
            .unwrap_or_else(|_| "搜,s ,search ".to_string())
            .split(',')
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let database_url = env::var("DATABASE_URL").ok().filter(|s| !s.is_empty());
        let seed_demo_data = env::var("SEED_DEMO_DATA")
            .ok()
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(database_url.is_none());

        Self {
            database_url,
            redis_url: env::var("REDIS_URL").ok().filter(|s| !s.is_empty()),
            qdrant_url: env::var("QDRANT_URL").ok().filter(|s| !s.is_empty()),
            qdrant_collection: env::var("QDRANT_COLLECTION")
                .unwrap_or_else(|_| "sousou_docs".to_string()),
            tantivy_index_dir: env::var("TANTIVY_INDEX_DIR")
                .unwrap_or_else(|_| "./data/tantivy_index".to_string()),
            bot_endpoints,
            group_search_prefixes: prefixes,
            tg_api_id: env::var("TG_API_ID")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            tg_api_hash: env::var("TG_API_HASH").unwrap_or_default(),
            tg_sessions_dir: env::var("TG_SESSIONS_DIR")
                .unwrap_or_else(|_| "./data/sessions".to_string()),
            crawler_concurrency: env::var("CRAWLER_CONCURRENCY")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(4),
            crawler_max_history_messages: env::var("CRAWLER_MAX_HISTORY_MESSAGES")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(300),
            crawler_private_group_limit: env::var("CRAWLER_PRIVATE_GROUP_LIMIT_PER_ACCOUNT")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(450),
            crawler_dead_group_days: env::var("CRAWLER_DEAD_GROUP_DAYS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(7),
            crawler_enable_similar_channels: env::var("CRAWLER_ENABLE_SIMILAR_CHANNELS")
                .map(|v| v != "false" && v != "0")
                .unwrap_or(true),
            crawler_enabled: env::var("CRAWLER_ENABLED")
                .map(|v| v != "false" && v != "0")
                .unwrap_or(true),
            crawler_join_private_invites: env::var("CRAWLER_JOIN_PRIVATE_INVITES")
                .map(|v| v == "true" || v == "1")
                .unwrap_or(false),
            tg_sessions_json: env::var("TG_SESSIONS_JSON").unwrap_or_default(),
            embedding_mode,
            embedding_model_name: env::var("EMBEDDING_MODEL_NAME")
                .unwrap_or_else(|_| "BAAI/bge-small-zh-v1.5".to_string()),
            embedding_dim: env::var("EMBEDDING_DIM")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(512),
            embedding_api_base: env::var("EMBEDDING_API_BASE")
                .unwrap_or_else(|_| "https://api.siliconflow.cn/v1".to_string()),
            embedding_api_key: env::var("EMBEDDING_API_KEY").unwrap_or_default(),
            embedding_api_model: env::var("EMBEDDING_API_MODEL")
                .unwrap_or_else(|_| "BAAI/bge-m3".to_string()),
            embedding_api_dimensions: env::var("EMBEDDING_API_DIMENSIONS").ok().and_then(|v| v.trim().parse().ok()),
            embedding_query_instruction: env::var("EMBEDDING_QUERY_INSTRUCTION")
                .map(|v| v.replace("\\n", "\n"))
                .unwrap_or_default(),
            uv_reward_cents_per_search: env::var("UV_REWARD_CENTS_PER_SEARCH")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(2),
            ad_click_share_ratio: env::var("AD_CLICK_SHARE_RATIO")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0.30),
            payment_webhook_secret: env::var("PAYMENT_WEBHOOK_SECRET")
                .unwrap_or_else(|_| "sousou-webhook-secret".to_string()),
            public_base_url: env::var("PUBLIC_BASE_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    env::var("RAILWAY_PUBLIC_DOMAIN")
                        .ok()
                        .filter(|d| !d.trim().is_empty())
                        .map(|d| format!("https://{}", d.trim().trim_end_matches('/')))
                }),
            admin_bind_addr: env::var("PORT")
                .ok()
                .filter(|p| !p.trim().is_empty())
                .map(|p| format!("0.0.0.0:{}", p.trim()))
                .or_else(|| env::var("ADMIN_BIND_ADDR").ok())
                .unwrap_or_else(|| "0.0.0.0:8088".to_string()),
            admin_api_token: env::var("ADMIN_API_TOKEN")
                .unwrap_or_else(|_| "sousou-admin-dev-token".to_string()),
            tgcred_recompute_interval_secs: env::var("TGCRED_RECOMPUTE_INTERVAL_SECS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(1800),
            seed_demo_data,
            crawler_refresh_hours: env::var("CRAWLER_REFRESH_HOURS")
                .ok()
                .and_then(|v| v.parse().ok())
                .filter(|v: &i64| *v > 0)
                .unwrap_or(6),
            withdraw_min_cents: env::var("WITHDRAW_MIN_CENTS")
                .ok()
                .and_then(|v| v.parse().ok())
                .filter(|v: &i64| *v > 0)
                .unwrap_or(1000),
            weights: Arc::new(RwLock::new(weights)),
        }
    }
}
