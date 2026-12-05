-- ============================================================================
-- 0002: Admin console — real ad billing, ledger kinds, withdrawals, moderation,
--       persisted settings and audit trail. Idempotent: runs on every boot after 0001.
-- ============================================================================

-- --- Ad billing: daily rollover, millicent precision, lifetime spend, review notes ---
ALTER TABLE ad_campaigns ADD COLUMN IF NOT EXISTS spent_day DATE NOT NULL DEFAULT CURRENT_DATE;
ALTER TABLE ad_campaigns ADD COLUMN IF NOT EXISTS spend_remainder_millicents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE ad_campaigns ADD COLUMN IF NOT EXISTS total_spent_cents BIGINT NOT NULL DEFAULT 0;
ALTER TABLE ad_campaigns ADD COLUMN IF NOT EXISTS review_note TEXT NOT NULL DEFAULT '';
ALTER TABLE ad_campaigns ADD COLUMN IF NOT EXISTS reviewed_at TIMESTAMPTZ;
ALTER TABLE ad_campaigns ALTER COLUMN audit_status SET DEFAULT 'pending';
CREATE INDEX IF NOT EXISTS idx_ads_audit_created ON ad_campaigns (audit_status, created_at DESC);

-- --- Ledger: which bucket an entry moves, and the extra kinds the console writes ---
ALTER TABLE wallet_transactions ADD COLUMN IF NOT EXISTS balance_kind TEXT NOT NULL DEFAULT 'ad';
CREATE INDEX IF NOT EXISTS idx_wallet_tx_user_created ON wallet_transactions (tg_user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_wallet_tx_created ON wallet_transactions (created_at DESC);

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'wallet_transactions_tx_kind_check'
          AND pg_get_constraintdef(oid) LIKE '%withdraw_refund%'
    ) THEN
        ALTER TABLE wallet_transactions DROP CONSTRAINT IF EXISTS wallet_transactions_tx_kind_check;
        ALTER TABLE wallet_transactions ADD CONSTRAINT wallet_transactions_tx_kind_check CHECK (
            tx_kind IN (
                'usdt_deposit', 'admin_credit', 'admin_debit', 'ad_spend', 'group_uv_reward',
                'earning_to_ad_swap', 'withdraw_request', 'withdraw_refund'
            )
        );
    END IF;
END $$;

-- --- Group-owner withdrawals (earning balance is frozen into the request) ---
CREATE TABLE IF NOT EXISTS withdrawal_requests (
    id BIGSERIAL PRIMARY KEY,
    tg_user_id BIGINT NOT NULL,
    amount_cents BIGINT NOT NULL CHECK (amount_cents > 0),
    chain TEXT NOT NULL CHECK (chain IN ('TRC20', 'TON')),
    address TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'paid', 'rejected')),
    payout_tx_hash TEXT,
    reject_reason TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    processed_at TIMESTAMPTZ
);
CREATE INDEX IF NOT EXISTS idx_withdrawals_status ON withdrawal_requests (status, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_withdrawals_user ON withdrawal_requests (tg_user_id, created_at DESC);

-- --- User reports (/report) awaiting moderation ---
CREATE TABLE IF NOT EXISTS content_reports (
    id BIGSERIAL PRIMARY KEY,
    reporter_uid BIGINT,
    target TEXT NOT NULL,
    reason TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'resolved', 'dismissed')),
    resolution TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    resolved_at TIMESTAMPTZ
);
CREATE INDEX IF NOT EXISTS idx_reports_status ON content_reports (status, created_at ASC);

-- --- Persisted runtime settings (e.g. hot-tuned ranking weights) ---
CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value JSONB NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- --- Admin audit trail for money and moderation actions ---
CREATE TABLE IF NOT EXISTS admin_audit_log (
    id BIGSERIAL PRIMARY KEY,
    action TEXT NOT NULL,
    target TEXT NOT NULL DEFAULT '',
    detail JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_audit_created ON admin_audit_log (created_at DESC);

-- --- Analytics over search logs ---
CREATE INDEX IF NOT EXISTS idx_search_logs_created ON search_logs (created_at DESC);
