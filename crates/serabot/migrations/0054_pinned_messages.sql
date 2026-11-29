-- 0.74.39: messages the owner pinned inside a conversation. Both features are
-- UID-scoped like everything user-owned. The `branched_from` column on
-- `conversations` is added from store.rs (idempotent column check), because
-- migration fixtures re-run migrations on databases that already have it.

CREATE TABLE IF NOT EXISTS pinned_messages (
    user_id TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    message_id TEXT NOT NULL,
    pinned_at TEXT NOT NULL,
    PRIMARY KEY (user_id, conversation_id, message_id)
);
CREATE INDEX IF NOT EXISTS idx_pinned_conversation
    ON pinned_messages(user_id, conversation_id);
