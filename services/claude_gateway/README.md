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

All `/v1/*` routes require `Authorization: Bearer <SERABOT_CLAUDE_GATEWAY_TOKEN>`.

- `GET /health` — `{"status": "ok", "sdk": "claude-agent-sdk", "auth_configured": <bool>}`
- `GET /v1/models` — Lists supported Claude model IDs (`{"models": [...]}`).
- `POST /v1/turn` — Runs a single model turn with `{model, system, messages, tools, max_tokens}` (optional `profile` / `X-Claude-Profile` and `effort` / `reasoning_effort`) and returns `{content, tool_calls, usage, finish_reason}`. A failed turn returns `{error, code}`: `401` `auth_failed`, `402` `billing_failed`, `404` `model_not_found`, `429` `rate_limited`, `502` `turn_failed`, `503` `sdk_missing` / `cli_missing`, or `529` `overloaded`.
- `GET /v1/auth/status` — Returns `{signed_in, account, cli_installed, cli_version, sdk_installed, default_cli_login, profiles}` for the default and named gateway profiles.
- `POST /v1/auth/start` — Starts an interactive `claude auth login` sign-in flow for an optional `{profile}` (or generates `acct_<hex>`), returning `{flow_id, url, manual_url, profile, expires_in, mode}` (and `callback` / `state` when callback mode is available).
- `GET /v1/auth/flow/{flow_id}` — Polls a pending sign-in flow; returns `{"status": "pending", "profile"}`, `{"status": "expired"}`, or the completed flow result (`404` `flow_not_found` if unknown).
- `POST /v1/auth/complete` — Finishes a pending sign-in flow with `{flow_id, code}` (and optional `state` or pasted localhost callback URL), returning `{ok: true, profile, account}` or `{error, code}`.
- `POST /v1/auth/import-cli` — Checks for an existing `default` `claude` CLI login and returns `{ok: true, profile: "default", account}` (`404` `not_signed_in` if none).
- `POST /v1/auth/token` — Stores a pasted `claude setup-token` (`sk-ant-oat01-…`, plan-billed) or Console API key (`sk-ant-api…`, pay-as-you-go) for a named `{profile}` (optional `verify: true`), returning `{ok: true, profile, account, billing}` (and `quota` when verified).
- `POST /v1/auth/verify` — Probes a stored profile's credential or CLI login (via `X-Claude-Profile` header or `{profile}` body) against Anthropic, returning `{ok: true, profile, mode, billing, quota, model_count}` (`401` if rejected or not signed in).
- `POST /v1/auth/cancel` — Cancels and cleans up a pending sign-in flow with `{flow_id}`, returning `{ok: true}`.
- `GET /v1/auth/usage` — Returns subscription quota windows (`{available, quota}`) for optional `?profile=`, using the Anthropic OAuth usage endpoint or cached rate-limit info from recent turns.
