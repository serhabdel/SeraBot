# SeraBot 0.74.44 — Chatview Compactness & Remote MCP OAuth Plugins

## 1. Desktop Chatview Compactness Fixes
- **Thinking Card (`LiveCard`):** Eliminated the CSS class collision between `app.css` (`.live-card` / `.live-chip` for live-browser dialogs, now `.live-view-card` / `.live-view-chip` in `ui_live_view.rs` and `app.css`) and `system.css` (chat `LiveCard`). `LiveCard` is now locked to a compact horizontal row (`flex-direction: row`, `width: auto`, `box-shadow: none`) and blends cleanly inside `.activity` without a nested double border.
- **Todo List (`PlanPanel`) & Jobs Bar (`JobsPanel`):** Added `flex: 0 0 auto`, removed heavy shadow chrome, and capped `.plan-items` (`min(180px, 24vh)`) and `.jobs-list` (`min(160px, 22vh)`) with `overflow-y: auto`. `JobsPanel` stays collapsed on single-turn runs so it no longer duplicates `LiveCard`, and `.jobs-panel` width now aligns with `.plan-panel`.
- **Pinned Strip & Context Meter:** Styled `.pinned-chip-jump` cleanly (no unstyled native button inside chips), kept `.pinned-strip` to a single horizontally scrollable row, and added `.chat-ctx-meter` styling so `Context {p}%` is never clipped by `.ctx-meter`.

## 2. Remote MCP OAuth Sign-In Plugins (AgentMail + 5 More)
- Added schema v2 `oauth` manifests for **AgentMail** (`https://mcp.agentmail.to/mcp`) and **Todoist** (`https://ai.todoist.net/mcp`).
- Upgraded **Tavily** (`https://mcp.tavily.com/mcp`), **Firecrawl** (`https://mcp.firecrawl.dev/v2/mcp-oauth`), **Exa** (`https://mcp.exa.ai/mcp/oauth`), and **Resend** (`https://mcp.resend.com/mcp`) from schema v1 `*.example.invalid` placeholders to schema v2 `oauth`.
- Existing native API-key / token connectors remain intact as optional fallbacks. Newly added/upgraded real-host manifests are unverified until the owner signs in and runs them live.
