# Release 0.75.2 — Full Mobile ↔ Desktop Parity & Unified Command Center

**SeraBot `0.75.2`** brings **full server-feature parity between Android (`apps/serabot_mobile`) and Windows Desktop (`crates/serabot-desktop`)**, introduces a UID-scoped **Unified Command Center (`GET /v1/overview`)**, adds real-time governance SSE events, polishes Desktop governance & workflow recovery UX, and establishes **Mobile ↔ Desktop lockstep parity** as a permanent project rule in `AGENTS.md`.

---

## 1. Unified Command Center & Live Governance Events (`crates/serabot`)

- **`GET /v1/overview` (`crates/serabot/src/api/approvals.rs`, `api/mod.rs`):** UID-scoped aggregation endpoint returning:
  - `pending_approvals` count
  - `paused_routines` list (auto-paused routines with `consecutive_failures` and `paused_reason`)
  - `pending_skill_proposals` count
  - `active_boundaries` count and cumulative `boundary_hits`
  - `custom_tools_enabled` count and `python_ready` boolean
  - Strictly scoped to the authenticated member (`overview_aggregates_uid_scoped_governance_counts_without_leaking`).
- **Real-time Governance SSE Events:**
  - `gateway.rs`: emits non-sensitive `boundary.denied` (in `execute` & `execute_approved`) and `boundary.require_approval` (in `execute`) SSE events.
  - `api/skills.rs`: emits `skill.proposal_decided` after proposal approve/reject audit writes.

---

## 2. Desktop Command Center & Governance Polish (`crates/serabot-desktop`)

- **`HomeView` Governance & Automation Strip (`ui_home.rs`, `api/extra.rs`):** Loads `GET /v1/overview` (gracefully ignoring `404` for older servers) and displays interactive stat tiles (**Paused routines**, **Proposed skills**, **Action boundaries**, **Custom tools**) plus plain-English headlines on Pending Approvals cards via `split_approval_summary`.
- **14 Tool Packs Shared Catalog (`capabilities.rs`, `ui_settings.rs`):** Exported unified `KNOWN_TOOL_PACKS` (including `vault`, `fleet`, `python`, `custom`, `routines`) across Desktop settings and bot configuration.
- **Proposed Skills Inline Edit-before-Approve (`ui_skill_proposals.rs`):** Members can edit `description` and `SKILL.md` body inline before approving and publishing a bot-proposed skill.
- **One-Click `Reset & Resume` (`ui_workflows.rs`, `assets/system.css`):** Auto-paused routines display a responsive `.routine-paused-banner` with a single-click `Reset & Resume` action that resets failure counters and re-enables the routine.

---

## 3. Full Mobile ↔ Desktop Parity (`apps/serabot_mobile`)

Excluding PC-local-only tools (`ACP Claude Code`, `Desktop Network Relay`, `Local Folders`, `rust-analyzer` LSP), Android now matches every server-backed capability from `0.75.0` and `0.75.1`:

- **Today Command Center (`screens/today_screen.dart`):** Accessible via the `ChatsScreen` AppBar (`open-today`), Settings (`today-overview-settings`), and Quick Jump (`screen-today`), displaying `/v1/overview` tiles, auto-paused routine recovery cards, plain-English pending approval allow/deny cards, and recent conversations.
- **Action Boundaries (`screens/boundaries_screen.dart`):** Full CRUD for UID-scoped deny-before-allow rules (`GET/POST /v1/boundaries`, `PUT/DELETE /v1/boundaries/{id}`) plus live audit-history simulation (`POST /v1/boundaries/dry-run`).
- **Proposed Skills (`screens/skill_proposals_screen.dart`):** Pending / Approved / Dismissed Learning Queue with inline `SKILL.md` preview, Edit & Publish override, Approve, and Dismiss.
- **Audit Trail & CSV Export (`screens/audit_screen.dart`):** Searchable, category-chip filtered UID-scoped audit log (`GET /v1/audit`) with RFC 4180 formula-safe CSV export shared cleanly via `DeviceActions.shareFile` (`GET /v1/audit/export.csv`).
- **Tools Studio (`screens/tools_studio_screen.dart`):** 3-tab studio managing per-user `custom.<slug>` Python/webhook tools (with interactive JSON test modal), Managed Python Workspace status & PEP 508 binary-wheel installs (`POST /v1/python/install`), and Custom Remote HTTPS MCP servers (`/v1/marketplace/custom*`).
- **Bot Strict Mode & 14 Tool Packs (`screens/bots_screen.dart`):** `BotSettingsScreen` exposes `strict_tools` (`SwitchListTile`) and all 14 `knownToolPacks` (`FilterChip`s) synced with `PUT /v1/bots/{bot}`.
- **Workflows Recovery, Run History & Custom Routines (`screens/workflows_screen.dart`):** Auto-paused banner with `Reset & Resume`, Run Now trigger, Run History modal sheet (`GET /v1/routines/{id}/runs`), and Custom Recurring Routine create/edit/delete (`PUT/DELETE /v1/routines/{name}`).
- **Plain-English Approvals & Live Boundary Refresh (`screens/approvals_screen.dart`, `chat_screen.dart`, `app_state.dart`):** Collapsible `ExpansionTile('Technical details')` below plain-English headlines, plus automatic approval refresh on `boundary.require_approval` SSE events.

---

## 4. Permanent Parity Governance & Version Metadata

- Added **Mobile ↔ Desktop parity (owner decision, from 0.75.2)** under Release batches in [`AGENTS.md`](../AGENTS.md).
- Bumped `Cargo.toml` / `Cargo.lock` to `0.75.2` and `apps/serabot_mobile/pubspec.yaml` to `0.75.2+124`.

### Verification Scope
- Verified via `cargo fmt`, `cargo clippy --workspace --all-targets`, `cargo clippy -p serabot-desktop --features ui-check`, Rust workspace synthetic test suites (`serabot` + `serabot-desktop`), and Flutter `flutter analyze && flutter test` (including `test/v75_2_parity_test.dart` with synthetic `MockClient` fixtures).
- Live owner testing on a real server instance is still required for real OAuth/MCP servers, PyPI wheel downloads, and physical Android share-sheet CSV export.
