# SeraBot `0.75.x` → `0.76.0` Strategic Roadmap

> **Status:** Planning baseline starting after `v0.75.3`.
> Per the release rules in [`AGENTS.md`](../AGENTS.md), SeraBot advances in **patch batches** on top of `0.75` (`0.75.4`, `0.75.5`, …) until the owner explicitly signs off before moving to `0.76.0`. Every server-backed release ships in **Desktop (`crates/serabot-desktop`) ↔ Mobile (`apps/serabot_mobile`) lockstep parity**, excluding strictly PC-local bridges (`ACP Claude Code`, `Desktop Network Relay`, `Local Folders`, local `rust-analyzer` LSP).

---

## Architectural Guardrails (Non-Negotiable Invariants)

Every planned feature must preserve SeraBot's core boundary:

| Axis | Invariant | Explicitly Out of Scope |
| --- | --- | --- |
| **Deployment** | One Rust binary + one SQLite/WAL file (`≤ ~10` invited members) | Docker stacks, PostgreSQL, Redis, separate microservices |
| **Isolation** | Every store row, artifact, secret, routine, and eval is UID-scoped | Cross-user data access, admin reading member credentials |
| **Safety & Effects** | Every tool call & outbound effect routes through `gateway` (`boundaries` deny-before-allow, `Policy` blocklist, canonical-hash approvals, audit trail) | Bypassing `gateway`, `stdio` local plugins, un-gated arbitrary shell/filesystem paths |
| **Boundedness** | Deterministic Rust pipelines with explicit turn, depth, retry, and budget ceilings | Unbounded agent loops, free-form agent-to-agent chatter |
| **Clients** | Windows Dioxus Desktop + Flutter Android Mobile in parity, plus linked Telegram / allowlisted 1:1 WhatsApp | Full web SaaS dashboard or open self-signup |

---

## Milestone Plan

### `v0.75.4` — Deterministic Routine Pipelines, Approval Simulation & Nightly Safety Evals

**Goal:** Move recurring work from single-prompt cron triggers to inspectable multi-step pipelines while turning `0.75.3`'s Safety Eval Bench into an automated regression shield.

- **Server (`crates/serabot`)**
  - **Bounded Routine Pipelines (`routine_pipelines`):** Declarative JSON/TOML sequence of up to `8` deterministic steps (`fetch_source` → `rag_search` / `sql_read` → `extract` → `deliver_brief`), each with typed inputs/outputs, step-level timeout, and resumable cursor per `routine_run`. Failure stops safely before downstream delivery and respects the 3-strike circuit breaker + `user_automation_state` emergency freeze.
  - **Pre-Flight Boundary & Approval Impact Dry-Run:** When saving/editing a boundary rule (`PUT /v1/boundaries/{id}`), optionally compute a live impact summary (matching tools + recent audit hits + any standing grants that would now be superseded).
  - **Scheduled Nightly Safety Eval Sweeps (`OpsWatch`):** Optional nightly run of every member's saved `/v1/evals` suite (zero side effects); regression (`pass → fail`) raises an `ops` alert (`eval_regression`) to the member's configured channel and updates `GET /v1/overview` `eval_failing_count`.
  - **Artifact Lineage & Diff Strip:** Record parent artifact hash + producing `routine_run_id` / `turn_id` on `conversation_artifacts` and expose `GET /v1/artifacts/{hash}/diff` for markdown/text/JSON deliverables.
- **Desktop & Mobile Parity**
  - Visual multi-step pipeline timeline inside **Workflows** (`Step 1 → Step 2 → Step 3` status pills, per-step logs, "Re-run from failed step").
  - "Nightly eval sweep" toggle + regression alert preview in **Guardrail Evals**.
  - Boundary rule save confirmation banner showing matching standing grants before confirming tightening changes.

---

### `v0.75.5` — Named Document Collections, Inline Citation Popovers & Schema-Validated Extraction

**Goal:** Upgrade RAG and analyst workflows from flat per-user chunk search to curated collections with verifiable inline provenance.

- **Server (`crates/serabot`)**
  - **Document Collections (`doc_collections`):** UID-scoped named corpora (e.g., `contracts-2026`, `tax-guides`) assignable per bot (`bot.collections` + `strict_collections` flag) so domain specialists search only their approved shelf unless explicitly widened.
  - **Stable Citation Handles (`[cite:<doc_id>:<chunk_idx>]`):** Standardized chunk anchors returned by `rag_search` and preserved in assistant responses; backed by `GET /v1/documents/{id}/chunks/{idx}` returning exact surrounding context, page number (PDF/PPTX), and SHA-256 source hash.
  - **`extract_structured` Deterministic Tool:** Schema-bounded JSON extraction tool backed by explicit JSON Schema validation and `serde` checks against indexed documents or chat attachments—ideal for invoices, IDs, tables, and audit checklists before spreadsheet generation.
  - **OCR & Chunk Quality Diagnostics:** Flag low-density/scanned pages with coverage telemetry so members see when re-indexing or higher-DPI OCR is needed.
- **Desktop & Mobile Parity**
  - Collection tags & filter chips in **Library / Documents**, plus collection multi-select inside **Bot Settings**.
  - Tappable `[cite:...]` chips in Chat Markdown opening a bottom sheet (Mobile) / drawer (Desktop) with the exact source quote, page number, and "Open document" action.
  - Chunk / OCR inspector view per indexed document.

---

### `v0.75.6` — Unified Cross-Channel Triage Lane & Follow-Up Reminders

**Goal:** Give small teams one calm inbox across Email (`mail.*`), linked Telegram, and allowlisted 1:1 WhatsApp drafts without loosening outbound approval rules.

- **Server (`crates/serabot`)**
  - **Unified Triage Feed (`GET /v1/triage`):** Deterministic aggregation of unarchived inbound emails flagged by `mail` triage rules, allowlisted WhatsApp 1:1 threads needing a reply, and drafted bot replies waiting for member approval—strictly UID-scoped and sorted by urgency/deadline.
  - **Wait-for-Reply Thread Trackers:** Bounded follow-up watch (`POST /v1/mail/messages/{uid}/wait-reply`) that emits a reminder card or morning brief item if no correlated `In-Reply-To` arrives by `due_at` (never auto-sends a nudge).
  - **Voice-Note → Structured Action Pipeline:** Consistent extraction of tasks, deadlines, and draft replies from uploaded audio/Telegram voice notes (reusing Mistral Voxtral transcription), staged as draft approvals/tasks rather than direct writes.
  - **Idempotent Outbound Delivery Ledger:** Uniform idempotency key across `mail_send`, `whatsapp_link_send`, and `telegram_send_document` retries to guarantee zero duplicate sends after transient network disconnects.
- **Desktop & Mobile Parity**
  - Full **Mobile Mail Reader / Compose / Signature / Deliverability** catch-up matching Desktop `ui_mail.rs` (`folders`, search operators `from:` / `has:attachment`, swipe snooze, draft editing, approval-gated Send).
  - Shared **Triage** tab / card view showing Mail + WhatsApp/Telegram drafted replies side-by-side with `Critical`/`Elevated`/`Standard` approval badges.

---

### `v0.75.7` — Budget Circuit Breakers, Cache/Route ROI & Guardrail Model Canaries

**Goal:** Turn passive cost & latency metrics (`costs.rs`, `usage_insights.rs`) into predictable guardrails so unexpected loops or provider drift never surprise a member's bill.

- **Server (`crates/serabot`)**
  - **Soft/Hard Budget Circuit Breakers (`budget_policy`):** At `80%` monthly budget alert only; at `100%` (opt-in per member, default warn-only) automatically switch scheduled background routines to a cheaper configured fallback route or pause non-critical background routines while keeping interactive owner chat available.
  - **Prompt Cache & Route ROI Breakdown:** Attribute `cache_read_tokens`, `cache_write_tokens`, latency p50/p95, and failover count per bot AND per routine (`routine_runs` + `client_turns`) so owners see which prompt or pack bloats context.
  - **Tool-Pack Footprint Advisor (`GET /v1/analytics/tool-footprint`):** Compute token overhead of preloaded `packs` per bot and flag unused tools eligible for `strict_tools` pruning.
  - **Safety Eval Route Canary:** Run synthetic boundary + schema + prompt-adherence checks against a newly configured provider route before promoting it to a bot's primary slot.
- **Desktop & Mobile Parity**
  - Per-bot & per-routine Cost / Cache-Hit leaderboard inside **Usage Insights** + **Budget Policy** switch (`Alert only` | `Downgrade routines` | `Pause routines`).
  - "Test route against safety evals" action button inside **AI Providers** / route editor.

---

### `v0.75.8` — Portable Workspace Portability, WAL/Backup Console & Offline Mobile Cache

**Goal:** Harden long-term reliability, disaster recovery, and flaky-network mobile ergonomics ahead of calling `0.75.x` complete.

- **Server (`crates/serabot`)**
  - **Credential-Free Member Workspace Export/Import:** Signed manifest ZIP (`GET /v1/workspace/bundle`, `POST /v1/workspace/import`) exporting a single member's bots, prompts, skills, boundary rules, safety evals, routines, and memories—deliberately excluding Vault/provider secrets—for clean migration or staging clone tests.
  - **SQLite WAL & Backup Health Endpoint (`GET /v1/ops/storage`):** Surfaces SQLite page count, WAL frame backlog, last `age` backup timestamp, last automatic test-restore verification status, and one-click owner `POST /v1/ops/backup-now` (`DESTRUCTIVE_TOOLS`/admin-gated).
  - **Continuous Synthetic Soak & Chaos Suite:** In-process harness exercising DB lock contention, SSE disconnect/resume cursors (`Last-Event-ID`), conditional 304 watcher storms, and emergency automation freeze/thaw races under synthetic load.
- **Desktop & Mobile Parity**
  - **Offline Read Cache & Outbox Reconcile (Mobile):** Local cache of recent conversation headers, pinned messages, `Today` snapshot, and `Prompts` so poor cellular networks remain readable while outgoing queued drafts reconcile cleanly on reconnect with explicit conflict badges.
  - **Backup & Restore Health** card in **Ops / Settings** (owner-only controls) + **Workspace Export/Import** drawer in **Settings → Advanced**.

---

### `v0.76.0` — Candidate Next Minor (Requires Explicit Owner Approval)

> Only after the owner confirms satisfaction with the `0.75.x` series.

- **Signed / Checksummed Catalog & Custom MCP Integrity:** Optional Ed25519 manifest signatures + SHA-256 tool-schema pin diffs when updating remote HTTPS MCP tool definitions (alerts if a remote MCP server quietly changes tool schemas).
- **Declarative Governance-as-Code Sync:** Bidirectional export/import of a single TOML governance profile (action boundaries + safety evals + bot `strict_tools`/`packs` + turn limits) for repeatable team templates across invited members.
- **Optional Hardware Passkey / WebAuthn Step-Up for `Critical` Approvals:** Require WebAuthn/biometric confirmation (`localhost`/OIDC origin bound) before approving `ApprovalRiskTier::Critical` actions (vault reveals, custom code saves, destructive deletes), preserving non-critical single-tap approvals.

---

## Per-Release Mobile ↔ Desktop Parity Checklist

Every `0.75.x` batch is considered incomplete until all boxes below are checked:

- [ ] **API & Event Contract:** All new `/v1/*` routes and SSE events documented cleanly and UID-scoped at the store boundary.
- [ ] **Desktop (`crates/serabot-desktop`):** Implemented, styled in shared CSS tokens (`system.css` / `--fs-*`), and verified with `cargo clippy -p serabot-desktop --features ui-check -- -D warnings`.
- [ ] **Mobile (`apps/serabot_mobile`):** Models (`models.dart` / `governance_models.dart`), `ApiClient` methods, screens, `QuickJumpSheet` entries (checked against `'action'` filter collision), and `flutter test` synthetic widget tests added alongside Desktop.
- [ ] **Security & Docs:** `AGENTS.md`, `README.md`, `tasks/todo.md`, and `docs/release-<version>.md` updated in the same release commit; live integrations marked unverified until tested against owner accounts.
