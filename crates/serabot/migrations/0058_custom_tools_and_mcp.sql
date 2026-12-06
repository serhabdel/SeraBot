-- v0.75.0: Per-user Custom Tools Studio (Python scripts & HTTPS webhooks) and Custom HTTPS MCP servers.
-- Strictly UID-scoped via primary key (user_id, slug); secrets live separately in UserSecrets.

CREATE TABLE IF NOT EXISTS custom_tools (
    user_id TEXT NOT NULL,
    slug TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    kind TEXT NOT NULL,
    config_json TEXT NOT NULL,
    parameters_schema_json TEXT NOT NULL,
    read_only INTEGER NOT NULL DEFAULT 1,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (user_id, slug)
);

CREATE INDEX IF NOT EXISTS idx_custom_tools_user ON custom_tools(user_id);

CREATE TABLE IF NOT EXISTS custom_mcp_servers (
    user_id TEXT NOT NULL,
    slug TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    url TEXT NOT NULL,
    auth_header TEXT NOT NULL DEFAULT 'Authorization',
    auth_scheme TEXT NOT NULL DEFAULT 'bearer',
    has_api_key INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (user_id, slug)
);

CREATE INDEX IF NOT EXISTS idx_custom_mcp_user ON custom_mcp_servers(user_id);
