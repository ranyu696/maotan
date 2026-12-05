-- 0003: curation verdicts for discovered channels/groups (rules, AI or admin).
CREATE TABLE IF NOT EXISTS peer_reviews (
    peer_id BIGINT PRIMARY KEY,
    verdict TEXT NOT NULL CHECK (verdict IN ('accept', 'reject', 'review')),
    reason_code TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL CHECK (source IN ('rules', 'ai', 'admin')),
    note TEXT NOT NULL DEFAULT '',
    reviewed_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_peer_reviews_verdict ON peer_reviews (verdict, reviewed_at DESC);
