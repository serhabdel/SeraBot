-- v0.75.6 (Pillar 4): MCP Tool-Schema Integrity.
-- Per-user pins of remote MCP tool schemas. Every tools/list response is
-- hashed (SHA-256 over canonical JSON) and compared against the stored pin;
-- a mismatch marks the tool as changed until the member accepts the new
-- schema or blocks the tool. The schema bodies themselves are kept so the
-- desktop and mobile clients can render a side-by-side diff. Every row is
-- UID-scoped.
-- NOTE: migration number 0067 is shared with other 0.75.6 pillars (0066/0068)
-- added by parallel sessions; the integrator resolves ordering at merge time.

CREATE TABLE IF NOT EXISTS mcp_tool_schema_pins (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    server_url TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    schema_sha256 TEXT NOT NULL,
    schema_json TEXT NOT NULL DEFAULT '{}',
    pinned_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    last_schema_sha256 TEXT NOT NULL,
    last_schema_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'pinned',
    UNIQUE(user_id, server_url, tool_name)
);

CREATE INDEX IF NOT EXISTS idx_mcp_pins_user
    ON mcp_tool_schema_pins(user_id, server_url);
