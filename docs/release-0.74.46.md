# Release 0.74.46 — Claude Plan Quota Optimization, Prompt Caching, On-Demand Tool Packs & UI Polish

## 1. Claude Agent SDK Gateway Optimization (`services/claude_gateway/`)
- **Warm `ClaudeSDKClient` session pool**: Reuses long-lived SDK sessions keyed by `(profile, session_key)` (300 s TTL, up to 16 sessions) and streams only new trailing turns instead of re-sending full conversation transcripts, preserving KV prompt caches across rounds.
- **Single-step `max_turns=1` & full usage capture**: Caps each SDK query to 1 turn so SeraBot captures `mcp__serabot__*` tool calls immediately without double agent loops, and captures `ResultMessage.usage` (`cache_read_input_tokens`, `cache_creation_input_tokens`) even when `error_max_turns` triggers after tool capture.
- **Ephemeral background calls & pool stats**: Supports `ephemeral: true` (sets `CLAUDE_CODE_SKIP_PROMPT_HISTORY=1` and bypasses the session pool) plus authenticated `GET /v1/stats`.

## 2. Wire Caching, Accurate Cache Accounting & Fast Background Routing
- **Anthropic prompt caching (`wire/anthropic.rs`)**: Introduces `SYSTEM_CACHE_SPLIT` so the static bot/rule prompt prefix is marked `cache_control: {"type": "ephemeral"}` separately from volatile per-turn context, plus cache breakpoints on the final tool schema and prior conversation turn.
- **Fixed gateway token accounting (`llm/wire_calls.rs`)**: Parses `cache_read_input_tokens` and `cache_creation_input_tokens` cleanly without clamping against `prompt_tokens`, and threads `session_key` and `ephemeral` + low effort through `Wire::ClaudeGateway`.
- **Background fast-model routing (`runtime/{models,compaction,extract}.rs`)**: Routes memory extraction, conflict checks, session summaries, and transcript compaction to `claude-haiku-4-5` (`effort = "low"`, `ephemeral = true`, configurable via `memory.fast_background_model`), skipping trivial acknowledgements (`ok`, `thanks`, `merci`, etc.) in `should_extract`.

## 3. On-Demand Tool Packs & Context Compaction
- **11 disjoint packs (`crates/serabot/src/tool_packs.rs`)**: Groups heavy tool suites (`office`, `browser`, `image`, `local`, `mail`, `cloud`, `social`, `projects`, `jobs`, `vault`, `fleet`) behind `pack_list` / `pack_load` (toggleable via `runtime.tool_packs_enabled`, default `true`), with deterministic `auto_preload_packs` (specialist manifests, attachments, ask mode, keyword hints) and conversation KV persistence.
- **Turn-loop & prompt efficiency (`runtime/{prompts,turn_loop}.rs`)**: Stabilizes the prompt prefix above `SYSTEM_CACHE_SPLIT`, compacts stale tool outputs (`> 12,000` chars from 2+ rounds earlier), defaults `claude-agent-sdk` turns to `"medium"` effort, and emits `active_packs` in `turn.context`.

## 4. Desktop UI Polish & Efficiency Visibility
- **Home Command Center (`ui_home.rs`, `assets/system.css`)**: Styled the `.home-*` layout and unified `.stat-tile` / `.stat-label` / `.stat-value` / `.stat-hint` cards with attention highlighting and Connected Plan Quota meters.
- **Usage & Turn Trace visibility (`ui_usage.rs`, `turn_trace.rs`, `ui/chat.rs`, `assets/pages-data.css`)**: Added `{pct}% cached` badges on the Tokens KPI card, a Connected Plan Quotas strip on Overview, an `active_packs` pill inside `TurnTraceBlock`, and markdown table/blockquote + composer focus micro-polish.
