-- 0006: content quality (engagement, reach, activity, substance), recomputed with TGCred.
ALTER TABLE tg_peers ADD COLUMN IF NOT EXISTS quality_score DOUBLE PRECISION NOT NULL DEFAULT 0.5;
