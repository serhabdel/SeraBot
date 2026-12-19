-- Pillar 3 (0.75.4): Unified Cross-Channel Triage Lane & Idempotent Delivery.
-- Every row is UID-scoped; all queries filter on user_id first.

CREATE TABLE IF NOT EXISTS triage_items (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    channel TEXT NOT NULL,
    source_id TEXT NOT NULL,
    subject TEXT NOT NULL DEFAULT '',
    snippet TEXT NOT NULL DEFAULT '',
    urgency TEXT NOT NULL DEFAULT 'standard',
    status TEXT NOT NULL DEFAULT 'open',
    due_at INTEGER,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_triage_items_user
    ON triage_items(user_id, status, urgency);

CREATE TABLE IF NOT EXISTS wait_reply_trackers (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    channel TEXT NOT NULL,
    source_id TEXT NOT NULL,
    message_id TEXT NOT NULL DEFAULT '',
    due_at INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'watching',
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_wait_reply_trackers_user
    ON wait_reply_trackers(user_id, status, due_at);

CREATE TABLE IF NOT EXISTS delivery_ledger (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    channel TEXT NOT NULL,
    destination TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending',
    created_at INTEGER NOT NULL,
    UNIQUE(user_id, idempotency_key)
);
CREATE INDEX IF NOT EXISTS idx_delivery_ledger_user
    ON delivery_ledger(user_id, created_at DESC);
