# SeraBot Claude Agent SDK Gateway (Opt-in)

Loopback-only HTTP bridge wrapping Python `claude-agent-sdk` for SeraBot.

- **Loopback-only**: Refuses any non-loopback bind host (`127.0.0.1` / `::1` only).
- **Token-authenticated**: Requires `Authorization: Bearer <SERABOT_CLAUDE_GATEWAY_TOKEN>` on `/v1/*` (fail-closed `503`/`401` if unset or mismatched).
- **Tool execution**: Disables built-in Claude Code tools (`tools=[]`, `setting_sources=[]`) and captures `mcp__serabot__<name>` tool calls so SeraBot's Rust `gateway` executes them with SeraBot's own permissions, approvals, and audit log.

## Setup

1. Install the package in a Python 3.12+ environment:

```bash
pip install -e services/claude_gateway
# or: pip install -r services/claude_gateway/requirements.txt
```

Dependency versions are pinned; change `requirements.txt` and
`pyproject.toml` together.

2. Sign in: `claude auth login`, a host `CLAUDE_CODE_OAUTH_TOKEN` (default
   account only), or add an account through the gateway (browser sign-in, a
   `claude setup-token` token, or a Console API key).

   The gateway removes inherited `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`,
   `ANTHROPIC_BASE_URL` and `CLAUDE_CODE_USE_BEDROCK` / `_VERTEX` / `_FOUNDRY`,
   so the Claude CLI never bills them. An API key is used only when it is stored
   for a gateway account.

3. Set a strong shared bearer token:

```bash
export SERABOT_CLAUDE_GATEWAY_TOKEN="$(python3 -c 'import secrets; print(secrets.token_urlsafe(32))')"
```

4. Start the loopback server:

```bash
uvicorn server:app --host 127.0.0.1 --port 8791
```

(Or from `services/claude_gateway/`: `serabot-claude-gateway --host 127.0.0.1 --port 8791`.)

## Endpoints

- `GET /health` — `{"status": "ok", "sdk": "claude-agent-sdk", "auth_configured": <bool>}`
- `GET /v1/models` — Lists supported Claude model IDs (Bearer token required).
- `POST /v1/turn` — Runs a single model turn with `{model, system, messages, tools, max_tokens}` and returns `{content, tool_calls, usage, finish_reason}` (Bearer token required). A failed turn returns `{error, code}`: 401 `auth_failed`, 402 `billing_failed`, 404 `model_not_found`, 429 `rate_limited`, 502 `turn_failed`, or 503 `sdk_missing` / `cli_missing`.
