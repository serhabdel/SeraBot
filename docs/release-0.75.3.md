# Release 0.75.3 — Risk-Tiered Approvals, Automation Freeze, HTTP 304 Cache, Safety Eval Bench, Mobile Parity & `0.75.4+` Roadmap

**SeraBot `0.75.3`** hardens runtime governance and operational efficiency across the server, Windows Desktop, and Android Mobile: adding **risk-tiered approval expiry & critical safeguards**, an **Emergency Automation Freeze**, **conditional HTTP (`ETag` / `Last-Modified` / `304`) watcher caching & source stagger**, a **Deterministic Safety & Guardrail Test Bench (`/v1/evals`)**, **full Mobile parity** (Standing Grants, Memory Hub & Review, Prompt Library, Guardrail Evals, Turn Safety Limits, Conversation Export, `304` badges), and a multi-release **`0.75.4+` Strategic Roadmap**.

---

## 1. Migration `0060` & UID-Scoped Storage (`crates/serabot`)

- **Migration `0060_risk_freeze_evals_and_http_cache.sql` (`store.rs`):**
  - Added `user_automation_state` (per-user emergency freeze state: `frozen_at`, `reason`, `updated_at`).
  - Added `source_http_cache` (per-user HTTP conditional validator cache: `etag`, `last_modified`, `updated_at`).
  - Added `safety_eval_cases` + index `idx_safety_eval_cases_user` (per-user deterministic guardrail test cases and last dry-run verdict/timestamp).
  - Altered `source_runs` adding `not_modified INTEGER NOT NULL DEFAULT 0` and extended `SourceRunStatus` / `list_source_run_status`.

---

## 2. Risk-Tiered Approval Expiry & Critical Safeguards (`gateway.rs`, Desktop & Mobile)

- **`ApprovalRiskTier` (`gateway.rs`):** Classified approval-gated tools into `Critical`, `Elevated`, and `Standard`:
  - `Critical` (`mail_send`, `mail_delete`, `mail_reply`, `agentmail_send`, `memory_delete`, `local_write`, `local_export`, `project_check`, `custom_tool_save`, `custom_tool_delete`, `routine_delete`): bounded TTL **≤ 10 minutes**, standing `Always allow` grants suppressed across gateway UI surfaces.
  - `Elevated` (external delivery, mail/filesystem mutations, irreversible writes): bounded TTL **≤ 60 minutes**.
  - `Standard`: respects the configured approval ceiling.
- **Audit & API Transparency:** Recorded `"risk_tier"` in `approval.requested` audit events and exposed `"risk_tier"` on `GET /v1/approvals`.
- **Desktop (`ui_cards.rs`, `ui/approvals.rs`) & Mobile (`approvals_screen.dart`, `chat_screen.dart`):** Render `Critical` / `Elevated` / `Standard` badges on approval cards and inline chat cards, and suppress `Always allow` on `Critical` requests.

---

## 3. Emergency Automation Freeze & Enriched Command Center (`scheduler.rs`, `api/routines.rs`, `api/approvals.rs`)

- **Kill Switch (`POST /v1/automation/freeze`, `POST /v1/automation/thaw`):**
  - Per-user emergency freeze persisted in `user_automation_state`.
  - `scheduler::due_routines` excludes frozen users via `uas.frozen_at IS NULL`.
  - Manual `POST /v1/routines/{name}/run` returns conflict when frozen.
  - `thaw` lifts the automation freeze while **preserving** routines paused by the 3-strike consecutive failure circuit breaker (`automation_freeze_skips_due_and_thaw_preserves_failure_pause`).
  - Emits non-sensitive `automation.frozen` / `automation.thawed` SSE events and includes `"automation"` status on `GET /v1/routines`.
- **Enriched `GET /v1/overview`:** Added `automation_frozen`, `automation_freeze_reason`, `pending_memory_reviews`, and `eval_failing_count` (`approvals.rs`), surfaced on Desktop **HomeView** / **Workflows** and Mobile **TodayScreen** / **WorkflowsScreen**.

---

## 4. Conditional HTTP Validator Caching (`304`) & Source Stagger (`fetch.rs`, `watcher.rs`, `api/monitoring.rs`)

- **`SafeFetcher::fetch_conditional` (`fetch.rs`):** Sends stored `If-None-Match` (`ETag`) / `If-Modified-Since` (`Last-Modified`) validators with a same-origin redirect validator guard and short-circuits on `304 Not Modified` without downloading or re-parsing unchanged payloads.
- **Watcher Integration (`watcher.rs`):** Reads/writes `source_http_cache`, tracks `WatchReport.not_modified`, records `not_modified` on `source_runs`, exposes `last_run.not_modified` on `GET /v1/monitoring/sources`, and adds `watch_all_with_stagger` honoring `config.schedule.source_stagger_secs` (skipping delays under `cfg!(test)`).
- **UI Surfacing:** Desktop (`ui_workflows.rs`) and Mobile (`workflows_screen.dart` `_SourceTile`) show an `Unchanged (304)` pill and concise status line instead of `0 items`.

---

## 5. Deterministic Safety & Guardrail Test Bench (`evals.rs`, `api/evals.rs`)

- **Zero-Effect Dry Evaluation:** Added UID-scoped `/v1/evals` (`GET`/`POST`), `/v1/evals/{id}` (`PUT`/`DELETE`), and `/v1/evals/run` (`POST`) evaluating `(bot, tool, args, destination)` against bot allowlists, the global content `Policy` blocklist, `boundaries::evaluate_boundaries` (strictly read-only—never incrementing boundary `hit_count` or executing any tool), and gateway approval/standing-grant classification (`eval_bench_evaluates_allow_require_approval_and_deny_without_side_effects`).
- **Desktop & Mobile Parity:** Added Desktop `SafetyEvalsCard` (`ui_evals.rs` in **Settings → Safety**) and Mobile `EvalsScreen` (linking directly from Today, Boundaries, Quick Jump, and Settings).

---

## 6. Full Mobile Catch-Up & Lockstep Parity (`apps/serabot_mobile`)

In addition to `0.75.3` core surfaces (risk badges, Standing Grants tab with revoke, freeze/thaw switch, 304 source pill, `Guardrail Evals`, `Today` new tiles), Android catches up on server-backed Desktop tools:

- **Prompt Library (`screens/prompts_screen.dart`):** Browse, create, edit, and delete reusable `/slash` prompts (`/v1/prompts*`).
- **Memory Hub & Review Queue (`screens/memory_screen.dart`):** Filter, search, add, delete UID-scoped memories (`/v1/memories*`), and resolve conflicting/duplicate review candidates (`keep`, `merge_into:<id>`, `delete` via `/v1/memory/review*`).
- **Turn Safety Limits (`screens/boundaries_screen.dart` `_TurnLimitsCard`):** View, update, and reset per-user tool-call / round ceilings (`/v1/settings/turn-limits`), plus AppBar shortcut to `EvalsScreen`.
- **Conversation Export (`screens/chat_screen.dart`):** Export Markdown (`.md`) and JSON (`.json`) transcripts directly from `chat-more-menu` via the OS share sheet (`/v1/conversations/{id}/export`).
- **Desktop Prompt Templates (`ui_prompts.rs`):** Companion prompt management panel on Desktop (`PromptTemplatesCard`).

---

## 7. `0.75.4+` Strategic Roadmap & Release Metadata

- Added [`docs/roadmap-0.75.x.md`](roadmap-0.75.x.md) outlining `v0.75.4` through `v0.75.8` and candidate `v0.76.0` themes, architectural guardrails, and per-release parity gates.
- Bumped workspace version (`Cargo.toml`, `Cargo.lock`) to `0.75.3` and Mobile (`apps/serabot_mobile/pubspec.yaml`) to `0.75.3+125`.

### Verification Scope
- All Rust server (`crates/serabot`), Desktop (`crates/serabot-desktop`, including `--features ui-check`), and Flutter (`apps/serabot_mobile`, including `test/v75_3_best_in_best_test.dart`) test suites verify behavior against synthetic fixtures, wiremock HTTP responders, and in-memory/temp SQLite databases.
- Live owner testing against production server instances and physical devices is still required before closing the manual owner checklist in [`tasks/todo.md`](../tasks/todo.md).
