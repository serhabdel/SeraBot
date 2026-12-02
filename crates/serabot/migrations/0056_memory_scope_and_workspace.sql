-- 0.74.45: Server-side attachment workspace & two-tier scoped memory.
BEGIN;

ALTER TABLE chat_attachments ADD COLUMN artifact_hash TEXT;

ALTER TABLE memories ADD COLUMN scope TEXT NOT NULL DEFAULT 'general';
ALTER TABLE memories ADD COLUMN expires_at TEXT;

CREATE INDEX idx_memories_user_scope ON memories(user_id, scope, bot, status);
CREATE INDEX idx_memories_user_expires ON memories(user_id, expires_at) WHERE expires_at IS NOT NULL;

COMMIT;
