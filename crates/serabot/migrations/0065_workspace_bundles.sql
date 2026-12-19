-- v0.75.4 (Pillar 5): Workspace Portability & Storage Health.
-- Per-user workspace bundle export history. The bundle ZIP itself is written
-- to the server's export directory and served back on demand; this table only
-- records what was exported, when, and the integrity hash. Every row is
-- UID-scoped: a member only ever sees their own exports.

CREATE TABLE IF NOT EXISTS workspace_bundle_exports (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    manifest_json TEXT NOT NULL,
    file_path TEXT NOT NULL,
    size_bytes INTEGER NOT NULL DEFAULT 0,
    sha256 TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_workspace_bundle_exports_user
    ON workspace_bundle_exports(user_id, created_at DESC);
