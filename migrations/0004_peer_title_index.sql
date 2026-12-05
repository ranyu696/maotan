-- 0004: one group can hold several public usernames; the crawler finds those twins by title.
CREATE INDEX IF NOT EXISTS idx_tg_peers_title ON tg_peers (title);
