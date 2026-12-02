-- 0.74.45: chat attachment artifact staging + two-tier scoped/expiring memory
-- Columns (`chat_attachments.artifact_hash`, `memories.scope`, `memories.expires_at`)
-- are added idempotently in `store.rs` before executing this index batch.

CREATE INDEX IF NOT EXISTS idx_memories_scope_bot
    ON memories(user_id, scope, bot, status);

CREATE INDEX IF NOT EXISTS idx_memories_expires_at
    ON memories(user_id, status, expires_at)
    WHERE expires_at IS NOT NULL;
