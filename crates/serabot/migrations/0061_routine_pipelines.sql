-- Bounded Routine Pipelines (0.75.4): declarative multi-step deterministic
-- sequences (up to 8 steps) with typed inputs/outputs, step-level timeout,
-- resumable cursor, and safe failure semantics.
--
-- Multi-user: every row is UID-scoped like all other user-owned tables.

CREATE TABLE IF NOT EXISTS routine_pipelines (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id),
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    steps_json TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_routine_pipelines_user
    ON routine_pipelines(user_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS routine_pipeline_runs (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id),
    pipeline_id TEXT NOT NULL REFERENCES routine_pipelines(id),
    status TEXT NOT NULL DEFAULT 'pending',
    current_step INTEGER NOT NULL DEFAULT 0,
    cursor_json TEXT NOT NULL DEFAULT '{}',
    started_at TEXT,
    finished_at TEXT,
    error TEXT
);

CREATE INDEX IF NOT EXISTS idx_routine_pipeline_runs_user
    ON routine_pipeline_runs(user_id, pipeline_id, started_at DESC);

CREATE INDEX IF NOT EXISTS idx_routine_pipeline_runs_pipeline
    ON routine_pipeline_runs(pipeline_id, started_at DESC);
