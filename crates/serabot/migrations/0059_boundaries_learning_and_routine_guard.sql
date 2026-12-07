-- v0.75.1: Per-user Named Action Boundary Rules (deny-before-allow gateway policy),
-- review-gated Skill Proposals (Teach-a-Task Learning Queue), and routine circuit-breaker columns.
-- Note: `routines.consecutive_failures` and `routines.paused_reason` are added idempotently
-- in Store::migrate() so pre-existing test fixtures upgrading through migrations remain resilient.

CREATE TABLE IF NOT EXISTS boundary_rules (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    enabled INTEGER NOT NULL DEFAULT 1,
    bot_pattern TEXT NOT NULL DEFAULT '*',
    tool_pattern TEXT NOT NULL DEFAULT '*',
    arg_contains TEXT NOT NULL DEFAULT '',
    host_pattern TEXT NOT NULL DEFAULT '',
    action TEXT NOT NULL CHECK (action IN ('deny', 'require_approval')),
    hit_count INTEGER NOT NULL DEFAULT 0,
    last_hit_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_boundary_rules_user
    ON boundary_rules(user_id, enabled, updated_at DESC);

CREATE TABLE IF NOT EXISTS skill_proposals (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    slug TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    body TEXT NOT NULL,
    rationale TEXT NOT NULL DEFAULT '',
    source_conversation_id TEXT,
    source_bot TEXT,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected')),
    created_at TEXT NOT NULL,
    decided_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_skill_proposals_user_status
    ON skill_proposals(user_id, status, created_at DESC);
