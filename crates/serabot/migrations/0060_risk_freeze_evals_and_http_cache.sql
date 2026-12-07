CREATE TABLE IF NOT EXISTS user_automation_state (
    user_id TEXT PRIMARY KEY,
    frozen_at TEXT,
    freeze_reason TEXT,
    frozen_routines_json TEXT NOT NULL DEFAULT '[]',
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS source_http_cache (
    user_id TEXT NOT NULL,
    source TEXT NOT NULL,
    etag TEXT,
    last_modified TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (user_id, source)
);

CREATE TABLE IF NOT EXISTS safety_eval_cases (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    bot TEXT NOT NULL DEFAULT 'main',
    tool TEXT NOT NULL,
    args_json TEXT NOT NULL DEFAULT '{}',
    destination TEXT NOT NULL DEFAULT '',
    expected_decision TEXT NOT NULL,
    last_passed INTEGER,
    last_actual TEXT,
    last_run_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_safety_eval_cases_user
    ON safety_eval_cases(user_id, updated_at DESC);
