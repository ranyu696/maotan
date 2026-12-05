-- ============================================================================
-- SouSou PostgreSQL Complete Schema (Hybrid Search + Video Vertical + Monetization)
-- ============================================================================

CREATE TABLE IF NOT EXISTS tg_peers (
    id BIGINT PRIMARY KEY,
    username TEXT,
    invite_hash TEXT,
    peer_type TEXT NOT NULL CHECK (peer_type IN ('channel', 'group', 'forum')),
    title TEXT NOT NULL,
    about TEXT NOT NULL DEFAULT '',
    member_count INTEGER NOT NULL DEFAULT 0,
    online_count INTEGER NOT NULL DEFAULT 0,
    avg_views DOUBLE PRECISION NOT NULL DEFAULT 0.0,
    active_posters_ratio DOUBLE PRECISION NOT NULL DEFAULT 0.0,
    tgcred_score DOUBLE PRECISION NOT NULL DEFAULT 0.15,
    impersonation_risk BOOLEAN NOT NULL DEFAULT FALSE,
    is_nsfw BOOLEAN NOT NULL DEFAULT FALSE,
    simhash BIGINT NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('pending', 'active', 'blacklisted', 'dead')),
    resident_account_id TEXT,
    last_crawled_msg_id INTEGER NOT NULL DEFAULT 0,
    last_message_at TIMESTAMPTZ,
    last_crawled_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_tg_peers_username ON tg_peers (LOWER(username));
CREATE INDEX IF NOT EXISTS idx_tg_peers_status_tgcred ON tg_peers (status, tgcred_score DESC);

CREATE TABLE IF NOT EXISTS indexed_documents (
    doc_id TEXT PRIMARY KEY,
    doc_kind TEXT NOT NULL CHECK (doc_kind IN ('channel', 'group', 'video', 'file', 'audio', 'photo', 'post', 'article')),
    peer_id BIGINT REFERENCES tg_peers(id) ON DELETE CASCADE,
    peer_username TEXT,
    peer_title TEXT NOT NULL,
    message_id BIGINT,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    media_codes TEXT[] NOT NULL DEFAULT '{}',
    media_meta JSONB NOT NULL DEFAULT '{}'::jsonb,
    media_fingerprint BIGINT NOT NULL DEFAULT 0,
    is_nsfw BOOLEAN NOT NULL DEFAULT FALSE,
    has_vector BOOLEAN NOT NULL DEFAULT FALSE,
    views INTEGER NOT NULL DEFAULT 0,
    forwards INTEGER NOT NULL DEFAULT 0,
    replies INTEGER NOT NULL DEFAULT 0,
    impressions BIGINT NOT NULL DEFAULT 0,
    clicks BIGINT NOT NULL DEFAULT 0,
    simhash BIGINT NOT NULL DEFAULT 0,
    published_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    indexed_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_docs_kind_published ON indexed_documents (doc_kind, published_at DESC);
CREATE INDEX IF NOT EXISTS idx_docs_peer_id ON indexed_documents (peer_id);
CREATE INDEX IF NOT EXISTS idx_docs_media_codes ON indexed_documents USING GIN (media_codes);
CREATE INDEX IF NOT EXISTS idx_docs_media_fp ON indexed_documents (media_fingerprint) WHERE media_fingerprint <> 0;

-- Directed graph edges for Twitter Tweepcred -> TGCred PageRank computation
CREATE TABLE IF NOT EXISTS peer_graph_edges (
    src_peer_id BIGINT NOT NULL,
    dst_peer_id BIGINT NOT NULL,
    edge_kind TEXT NOT NULL CHECK (edge_kind IN ('forward', 'mention', 'recommendation', 'link')),
    weight DOUBLE PRECISION NOT NULL DEFAULT 1.0,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (src_peer_id, dst_peer_id, edge_kind)
);

CREATE INDEX IF NOT EXISTS idx_graph_dst ON peer_graph_edges (dst_peer_id);

-- Multi-Bot Matrix Registry (Safe-iOS Main Bot + Unrestricted Video Sub-Bots)
CREATE TABLE IF NOT EXISTS bot_instances (
    bot_username TEXT PRIMARY KEY,
    token_masked TEXT NOT NULL,
    profile_mode TEXT NOT NULL CHECK (profile_mode IN ('safe_ios', 'full_access')),
    companion_bot_username TEXT,
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    total_queries BIGINT NOT NULL DEFAULT 0,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Group chat settings & Bot-in-group anti-flood / privacy authorization
CREATE TABLE IF NOT EXISTS group_settings (
    chat_id BIGINT PRIMARY KEY,
    chat_title TEXT NOT NULL,
    chat_username TEXT,
    owner_tg_uid BIGINT NOT NULL,
    trigger_mode TEXT NOT NULL DEFAULT 'prefix' CHECK (trigger_mode IN ('all', 'prefix', 'off')),
    auto_delete_secs INTEGER NOT NULL DEFAULT 60,
    allow_public_index BOOLEAN NOT NULL DEFAULT FALSE,
    safe_mode BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- MTProto crawler session pool (<500 joined groups watermark protection)
CREATE TABLE IF NOT EXISTS crawler_accounts (
    id TEXT PRIMARY KEY,
    phone_masked TEXT NOT NULL,
    session_path TEXT NOT NULL,
    proxy_url TEXT,
    status TEXT NOT NULL DEFAULT 'healthy' CHECK (status IN ('healthy', 'flood_wait', 'banned', 'disabled')),
    flood_wait_until TIMESTAMPTZ,
    joined_groups_count INTEGER NOT NULL DEFAULT 0,
    daily_joins INTEGER NOT NULL DEFAULT 0,
    total_crawled BIGINT NOT NULL DEFAULT 0,
    health_score DOUBLE PRECISION NOT NULL DEFAULT 100.0,
    last_used_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Snowball discovery & user /submit queue persistence
CREATE TABLE IF NOT EXISTS crawl_submissions (
    id BIGSERIAL PRIMARY KEY,
    raw_target TEXT NOT NULL UNIQUE,
    source TEXT NOT NULL,
    submitted_by_tg_uid BIGINT,
    priority INTEGER NOT NULL DEFAULT 50,
    state TEXT NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'processing', 'indexed', 'rejected', 'failed')),
    reject_reason TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    processed_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_submissions_queue ON crawl_submissions (state, priority DESC, created_at ASC);

-- Anti-spam & compliance blacklist (including CSAM zero-tolerance auto-bans)
CREATE TABLE IF NOT EXISTS blacklist_rules (
    id BIGSERIAL PRIMARY KEY,
    rule_type TEXT NOT NULL CHECK (rule_type IN ('peer_id', 'username', 'keyword', 'regex')),
    pattern TEXT NOT NULL UNIQUE,
    reason TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Unified Commercial Wallet (Advertisers + Group Owners 1:1 Internal Loop)
CREATE TABLE IF NOT EXISTS wallets (
    tg_user_id BIGINT PRIMARY KEY,
    ad_balance_cents BIGINT NOT NULL DEFAULT 0,
    earning_balance_cents BIGINT NOT NULL DEFAULT 0,
    total_recharged_cents BIGINT NOT NULL DEFAULT 0,
    total_earned_cents BIGINT NOT NULL DEFAULT 0,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS wallet_transactions (
    tx_id TEXT PRIMARY KEY,
    tg_user_id BIGINT NOT NULL,
    tx_kind TEXT NOT NULL CHECK (tx_kind IN ('usdt_deposit', 'admin_credit', 'ad_spend', 'group_uv_reward', 'earning_to_ad_swap', 'withdraw_request')),
    amount_cents BIGINT NOT NULL,
    memo TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Keyword Auction Top Ads + Sponsor Button Carousel
CREATE TABLE IF NOT EXISTS ad_campaigns (
    id BIGSERIAL PRIMARY KEY,
    owner_tg_uid BIGINT NOT NULL DEFAULT 0,
    advertiser TEXT NOT NULL,
    placement TEXT NOT NULL CHECK (placement IN ('top_keyword', 'button_sponsor', 'inline_top')),
    keywords TEXT[] NOT NULL DEFAULT '{}',
    match_mode TEXT NOT NULL DEFAULT 'broad' CHECK (match_mode IN ('exact', 'broad')),
    title TEXT NOT NULL,
    target_url TEXT NOT NULL,
    is_nsfw BOOLEAN NOT NULL DEFAULT FALSE,
    bid_cpm_cents INTEGER NOT NULL DEFAULT 100,
    daily_budget_cents INTEGER NOT NULL DEFAULT 10000,
    spent_today_cents INTEGER NOT NULL DEFAULT 0,
    impressions BIGINT NOT NULL DEFAULT 0,
    clicks BIGINT NOT NULL DEFAULT 0,
    audit_status TEXT NOT NULL DEFAULT 'approved' CHECK (audit_status IN ('pending', 'approved', 'rejected')),
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_ads_active_placement ON ad_campaigns (is_active, audit_status, placement);

-- Search telemetry & analytics
CREATE TABLE IF NOT EXISTS search_logs (
    id BIGSERIAL PRIMARY KEY,
    tg_user_id BIGINT,
    source_group_id BIGINT,
    bot_username TEXT NOT NULL DEFAULT 'default',
    query_raw TEXT NOT NULL,
    category TEXT NOT NULL,
    result_count INTEGER NOT NULL,
    latency_ms INTEGER NOT NULL,
    source_chat_type TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
