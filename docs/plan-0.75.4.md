# SeraBot `0.75.4` — "The Grand Convergence" (Massive Patch Release Plan)

> **Status:** Proposed plan — awaiting owner approval before any implementation begins.
> **Scope decision (owner):** Stay on the `0.75` minor per the patch-batch rule, but pack `0.75.4` with the highest-impact items drawn from across the entire `0.75.4`–`0.75.8` roadmap (`docs/roadmap-0.75.x.md`). This is deliberately the biggest patch release in SeraBot history.
> **Parity invariant:** Every server-backed feature ships in Desktop (`crates/serabot-desktop`) ↔ Mobile (`apps/serabot_mobile`) lockstep, per the standing release rule.

---

## Architectural Guardrails (Unchanged — Non-Negotiable)

| Axis | Invariant |
| --- | --- |
| **Deployment** | One Rust binary + one SQLite/WAL file (`≤ ~10` invited members). No Docker, PostgreSQL, Redis, or microservices. |
| **Isolation** | Every store row, artifact, secret, routine, eval, collection, and triage entry is UID-scoped. |
| **Safety & Effects** | Every tool call & outbound effect routes through `gateway` (`boundaries` deny-before-allow, `Policy` blocklist, canonical-hash approvals, audit trail). |
| **Boundedness** | Deterministic Rust pipelines with explicit turn, depth, retry, step, and budget ceilings. |
| **Clients** | Windows Dioxus Desktop + Flutter Android Mobile in parity, plus linked Telegram / allowlisted 1:1 WhatsApp. |

---

## Pillar 1 — Bounded Routine Pipelines & Nightly Safety Evals
*(drawn from roadmap `0.75.4`)*

**Goal:** Move recurring work from single-prompt cron triggers to inspectable multi-step pipelines, and turn the `0.75.3` Safety Eval Bench into an automated regression shield.

### Server (`crates/serabot`)
- **`routine_pipelines` (migration `0061`):** Declarative JSON/TOML sequence of up to `8` deterministic steps (`fetch_source` → `rag_search` / `sql_read` → `extract` → `deliver_brief`), each with typed inputs/outputs, step-level timeout, and resumable cursor per `routine_run`. Failure stops safely before downstream delivery and respects the 3-strike circuit breaker + `user_automation_state` emergency freeze.
- **Pre-Flight Boundary & Approval Impact Dry-Run:** When saving/editing a boundary rule (`PUT /v1/boundaries/{id}`), optionally compute a live impact summary (matching tools + recent audit hits + any standing grants that would now be superseded).
- **Scheduled Nightly Safety Eval Sweeps (`OpsWatch`):** Optional nightly run of every member's saved `/v1/evals` suite (zero side effects); regression (`pass → fail`) raises an `ops` alert (`eval_regression`) to the member's configured channel and updates `GET /v1/overview` `eval_failing_count`.
- **Artifact Lineage & Diff Strip:** Record parent artifact hash + producing `routine_run_id` / `turn_id` on `conversation_artifacts` and expose `GET /v1/artifacts/{hash}/diff` for markdown/text/JSON deliverables.

### Desktop & Mobile Parity
- Visual multi-step pipeline timeline inside **Workflows** (`Step 1 → Step 2 → Step 3` status pills, per-step logs, "Re-run from failed step").
- "Nightly eval sweep" toggle + regression alert preview in **Guardrail Evals**.
- Boundary rule save confirmation banner showing matching standing grants before confirming tightening changes.

---

## Pillar 2 — Document Collections & Verifiable Inline Citations
*(drawn from roadmap `0.75.5`)*

**Goal:** Upgrade RAG and analyst workflows from flat per-user chunk search to curated collections with verifiable inline provenance.

### Server (`crates/serabot`)
- **Document Collections (`doc_collections`, migration `0062`):** UID-scoped named corpora (e.g., `contracts-2026`, `tax-guides`) assignable per bot (`bot.collections` + `strict_collections` flag) so domain specialists search only their approved shelf unless explicitly widened.
- **Stable Citation Handles (`[cite:<doc_id>:<chunk_idx>]`):** Standardized chunk anchors returned by `rag_search` and preserved in assistant responses; backed by `GET /v1/documents/{id}/chunks/{idx}` returning exact surrounding context, page number (PDF/PPTX), and SHA-256 source hash.
- **`extract_structured` Deterministic Tool:** Schema-bounded JSON extraction tool backed by explicit JSON Schema validation and `serde` checks against indexed documents or chat attachments — ideal for invoices, IDs, tables, and audit checklists before spreadsheet generation.
- **OCR & Chunk Quality Diagnostics:** Flag low-density/scanned pages with coverage telemetry so members see when re-indexing or higher-DPI OCR is needed.

### Desktop & Mobile Parity
- Collection tags & filter chips in **Library / Documents**, plus collection multi-select inside **Bot Settings**.
- Tappable `[cite:...]` chips in Chat Markdown opening a bottom sheet (Mobile) / drawer (Desktop) with the exact source quote, page number, and "Open document" action.
- Chunk / OCR inspector view per indexed document.

---

## Pillar 3 — Unified Cross-Channel Triage Lane & Idempotent Delivery
*(drawn from roadmap `0.75.6`)*

**Goal:** Give small teams one calm inbox across Email (`mail.*`), linked Telegram, and allowlisted 1:1 WhatsApp drafts without loosening outbound approval rules.

### Server (`crates/serabot`)
- **Unified Triage Feed (`GET /v1/triage`, migration `0063`):** Deterministic aggregation of unarchived inbound emails flagged by `mail` triage rules, allowlisted WhatsApp 1:1 threads needing a reply, and drafted bot replies waiting for member approval — strictly UID-scoped and sorted by urgency/deadline.
- **Wait-for-Reply Thread Trackers:** Bounded follow-up watch (`POST /v1/mail/messages/{uid}/wait-reply`) that emits a reminder card or morning brief item if no correlated `In-Reply-To` arrives by `due_at` (never auto-sends a nudge).
- **Voice-Note → Structured Action Pipeline:** Consistent extraction of tasks, deadlines, and draft replies from uploaded audio/Telegram voice notes (reusing Mistral Voxtral transcription), staged as draft approvals/tasks rather than direct writes.
- **Idempotent Outbound Delivery Ledger:** Uniform idempotency key across `mail_send`, `whatsapp_link_send`, and `telegram_send_document` retries to guarantee zero duplicate sends after transient network disconnects.

### Desktop & Mobile Parity
- Full **Mobile Mail Reader / Compose / Signature / Deliverability** catch-up matching Desktop `ui_mail.rs` (`folders`, search operators `from:` / `has:attachment`, swipe snooze, draft editing, approval-gated Send).
- Shared **Triage** tab / card view showing Mail + WhatsApp/Telegram drafted replies side-by-side with `Critical`/`Elevated`/`Standard` approval badges.

---

## Pillar 4 — Budget Circuit Breakers & Route ROI
*(drawn from roadmap `0.75.7`)*

**Goal:** Turn passive cost & latency metrics (`costs.rs`, `usage_insights.rs`) into predictable guardrails so unexpected loops or provider drift never surprise a member's bill.

### Server (`crates/serabot`)
- **Soft/Hard Budget Circuit Breakers (`budget_policy`, migration `0064`):** At `80%` monthly budget alert only; at `100%` (opt-in per member, default warn-only) automatically switch scheduled background routines to a cheaper configured fallback route or pause non-critical background routines while keeping interactive owner chat available.
- **Prompt Cache & Route ROI Breakdown:** Attribute `cache_read_tokens`, `cache_write_tokens`, latency p50/p95, and failover count per bot AND per routine (`routine_runs` + `client_turns`) so owners see which prompt or pack bloats context.
- **Tool-Pack Footprint Advisor (`GET /v1/analytics/tool-footprint`):** Compute token overhead of preloaded `packs` per bot and flag unused tools eligible for `strict_tools` pruning.
- **Safety Eval Route Canary:** Run synthetic boundary + schema + prompt-adherence checks against a newly configured provider route before promoting it to a bot's primary slot.

### Desktop & Mobile Parity
- Per-bot & per-routine Cost / Cache-Hit leaderboard inside **Usage Insights** + **Budget Policy** switch (`Alert only` | `Downgrade routines` | `Pause routines`).
- "Test route against safety evals" action button inside **AI Providers** / route editor.

---

## Pillar 5 — Workspace Portability & Storage Health
*(drawn from roadmap `0.75.8`)*

**Goal:** Harden long-term reliability, disaster recovery, and flaky-network mobile ergonomics.

### Server (`crates/serabot`)
- **Credential-Free Member Workspace Export/Import (migration `0065`):** Signed manifest ZIP (`GET /v1/workspace/bundle`, `POST /v1/workspace/import`) exporting a single member's bots, prompts, skills, boundary rules, safety evals, routines, collections, and memories — deliberately excluding Vault/provider secrets — for clean migration or staging clone tests.
- **SQLite WAL & Backup Health Endpoint (`GET /v1/ops/storage`):** Surfaces SQLite page count, WAL frame backlog, last `age` backup timestamp, last automatic test-restore verification status, and one-click owner `POST /v1/ops/backup-now` (`DESTRUCTIVE_TOOLS`/admin-gated).

### Desktop & Mobile Parity
- **Offline Read Cache & Outbox Reconcile (Mobile):** Local cache of recent conversation headers, pinned messages, `Today` snapshot, and `Prompts` so poor cellular networks remain readable while outgoing queued drafts reconcile cleanly on reconnect with explicit conflict badges.
- **Backup & Restore Health** card in **Ops / Settings** (owner-only controls) + **Workspace Export/Import** drawer in **Settings → Advanced**.

---

## Release Mechanics

| Item | Detail |
| --- | --- |
| **Version bump** | `Cargo.toml` / `Cargo.lock`: `0.75.3` → `0.75.4`; `apps/serabot_mobile/pubspec.yaml`: `0.75.3+125` → `0.75.4+126` |
| **New migrations** | `0061_routine_pipelines.sql`, `0062_doc_collections.sql`, `0063_triage_and_delivery.sql`, `0064_budget_policy.sql`, `0065_workspace_bundles.sql` |
| **New docs** | `docs/release-0.75.4.md`; update `docs/roadmap-0.75.x.md` (mark absorbed items), `README.md`, `AGENTS.md`, `tasks/todo.md` |
| **Verification gate** | `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked`, `cargo build --release --locked`, `flutter test` — all against synthetic fixtures |
| **Parity checklist** | Every `/v1/*` route + SSE event UID-scoped; Desktop styled in `system.css` tokens; Mobile models + `ApiClient` + screens + `QuickJumpSheet` entries + widget tests |

---

## Phasing Options (owner decision)

Given the scope (5 pillars, ~5 migrations, ~20+ new API routes, Desktop + Mobile surfaces for each), there are three ways to ship:

| Option | Description |
| --- | --- |
| **A — All at once** | Ship all 5 pillars as a single `0.75.4`. True "biggest ever." Highest risk, longest release cycle. |
| **B — Two sub-batches** | `0.75.4` = Pillars 1+2+3 (automation, intelligence, triage). `0.75.5` = Pillars 4+5 (cost guardrails, portability). Balanced scope per release. |
| **C — Three sub-batches** | `0.75.4` = Pillars 1+2. `0.75.5` = Pillars 3+4. `0.75.6` = Pillar 5. Smallest per-release risk. |

> **Recommendation:** Option B. Pillars 1–3 form a coherent "automation & intelligence" theme; Pillars 4–5 form a "guardrails & portability" theme. Each sub-batch is still the biggest release in its category.

---

## What This Defers (moves to `0.75.5+` or `0.76.0`)

- Signed / checksummed MCP catalog & custom tool integrity (Ed25519 manifest signatures) → `0.76.0` candidate
- Declarative governance-as-code sync (TOML profile export/import) → `0.76.0` candidate
- WebAuthn / passkey step-up for `Critical` approvals → `0.76.0` candidate
- Continuous synthetic soak & chaos suite → future hardening batch
