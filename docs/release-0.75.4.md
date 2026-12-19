# Release 0.75.4 — The Grand Convergence

**SeraBot `0.75.4`** is the biggest patch release in SeraBot history: five major feature pillars shipped simultaneously across the server, Windows Desktop, and Android Mobile, all in lockstep parity. This release converges the strongest items from the `0.75.4`–`0.75.8` strategic roadmap into a single massive patch, without bumping the minor version.

---

## Pillar 1 — Bounded Routine Pipelines & Nightly Safety Evals

**Migration `0061_routine_pipelines.sql`** adds `routine_pipelines` and `routine_pipeline_runs` tables, plus `parent_hash` / `produced_by_run_id` lineage columns on `conversation_artifacts`.

- **Declarative multi-step pipelines** (`routine_pipelines.rs`): Up to 8 deterministic steps (`FetchSource` → `RagSearch`/`SqlRead` → `Extract` → `DeliverBrief`), each with typed inputs/outputs, per-step timeout (1–120s clamped), and resumable cursor per run. Failure stops safely before downstream delivery. Respects the `user_automation_state` emergency freeze and the 3-strike circuit breaker (kv-backed, auto-disables on repeated failure).
- **API** (`api/routine_pipelines.rs`): `GET/POST /v1/pipelines`, `PUT/DELETE /v1/pipelines/{id}`, `POST /v1/pipelines/{id}/run` (with `from_step` for re-run from failed step), `GET /v1/pipelines/{id}/runs`, `GET /v1/artifacts/{hash}/diff`, `GET /v1/artifacts/{hash}/lineage`.
- **Nightly safety eval sweeps** (`ops.rs`): Optional per-user opt-in nightly run of saved `/v1/evals` suites (zero side effects). Regression (`pass → fail`) raises an `eval_regression` ops alert. Config: `[ops] eval_sweep_enabled` (default false), `eval_sweep_hour_utc` (default 3).
- **Pre-flight boundary dry-run** (`api/boundaries.rs`): `PUT /v1/boundaries/{id}?dry_run=true` returns an impact summary (matching tools, recent audit hits, standing grants superseded) without persisting.
- **Artifact lineage & diff**: Parent artifact hash + producing run/turn recorded on artifacts; line-based diff endpoint for markdown/text/JSON deliverables.
- **Desktop**: `PipelineCard` + `PipelineStatusPill` in `ui_workflows.rs` (step timeline pills, per-step logs, re-run from failed step).
- **Mobile**: Full pipeline list + timeline in `workflows_screen.dart`.

## Pillar 2 — Document Collections & Verifiable Inline Citations

**Migration `0062_doc_collections.sql`** adds `doc_collections`, `doc_collection_members`, and `bot_collections` tables.

- **Named document collections** (`doc_collections.rs`): UID-scoped corpora (e.g., `contracts-2026`) assignable per bot with a `strict` flag — domain specialists search only their approved shelf.
- **Stable citation handles** `[cite:<doc_id>:<chunk_idx>]`: Generate/parse/find functions; `GET /v1/documents/{id}/chunks/{idx}` returns exact chunk text + surrounding context + page number + SHA-256 source hash.
- **Collection-scoped RAG** (`search_collections`): Filters retriever results to member documents with oversampling compensation.
- **`extract_structured` tool** (`extract_structured.rs`): Deterministic JSON-Schema validator (type/properties/required/items/enum/min/max/minLength/maxLength/pattern/additionalProperties/minItems/maxItems) — no LLM call. Registered in `SHARED_TOOLS`.
- **OCR & chunk quality diagnostics** (`documents.rs`): `document_quality_report` with per-page char counts, `low_density` flags (<40 chars), `low_density_ratio`, `likely_scanned` (≥34% low-density).
- **API** (`api/collections.rs`): Full collection CRUD, membership management, bot assignment, chunk context retrieval.
- **Desktop**: Collection filter chips in `ui_library.rs`, multi-select with strict toggle in bot settings, `[cite:...]` tappable chips in markdown opening a source drawer (`CitationDrawer`).
- **Mobile**: Collection FilterChips in library, multi-select in bot settings, citation chip bottom sheet in chat.

## Pillar 3 — Unified Cross-Channel Triage Lane & Idempotent Delivery

**Migration `0063_triage_and_delivery.sql`** adds `triage_items`, `wait_reply_trackers`, and `delivery_ledger` (with `UNIQUE(user_id, idempotency_key)`).

- **Unified triage feed** (`triage.rs`, `GET /v1/triage`): Deterministic aggregation of unarchived inbound emails, allowlisted WhatsApp 1:1 threads needing reply, and drafted bot replies waiting for approval — sorted by urgency/deadline, UID-scoped.
- **Wait-for-reply trackers**: `POST /v1/mail/messages/{uid}/wait-reply` creates a bounded follow-up watch; emits a reminder if no correlated `In-Reply-To` arrives by `due_at`. Never auto-sends.
- **Idempotent delivery ledger**: SHA-256 idempotency key (user + channel + destination + content). `mail_send` checks the ledger before SMTP send, skips with `already_sent` on repeat, records after. Ledger is channel-agnostic and ready for WhatsApp/Telegram wiring.
- **Voice-note → structured action pipeline**: `POST /v1/audio/transcribe` returns `suggested_actions` as staged drafts (no direct writes).
- **Desktop**: `TriageCard` in `ui_triage.rs` (Settings → Safety).
- **Mobile**: `triage_screen.dart` with models, API client, quick-jump nav.

## Pillar 4 — Budget Circuit Breakers & Route ROI

**Migration `0064_budget_policy.sql`** adds `budget_policies` and `route_roi_metrics` tables.

- **Soft/hard budget circuit breakers** (`budget_policy.rs`): At 80% monthly budget → alert only. At 100% → per policy mode: `AlertOnly`, `DowngradeRoutines` (switch to cheaper fallback route), or `PauseRoutines` (pause non-critical background routines). Interactive owner chat is never gated.
- **Prompt cache & route ROI** (`GET /v1/analytics/route-roi`): `cache_read_tokens`, `cache_write_tokens`, latency p50/p95, failover count per bot AND per routine. ROI recording hooks in `turn_loop.rs` and `failover.rs`.
- **Tool-pack footprint advisor** (`GET /v1/analytics/tool-footprint`): Computes token overhead of preloaded packs per bot, flags unused tools eligible for `strict_tools` pruning.
- **Safety eval route canary** (`POST /v1/providers/{id}/canary`): Runs synthetic boundary + schema + prompt-adherence checks against a newly configured provider route before promotion.
- **Scheduler budget gate**: Wired into `main.rs` — scheduled routines only, interactive chat never blocked.
- **Desktop**: Budget Policy card + Cost/Cache-Hit leaderboard in Usage Insights; "Test route" canary button on provider cards.
- **Mobile**: Matching budget switch + leaderboard, canary button in provider settings.

## Pillar 5 — Workspace Portability & Storage Health

**Migration `0065_workspace_bundles.sql`** adds `workspace_bundle_exports` table.

- **Credential-free workspace export** (`workspace_bundle.rs`): `GET /v1/workspace/bundle` creates a signed ZIP (`manifest.json` + `MANIFEST.sha256`) containing bots, prompts, skills, boundary rules, safety evals, routines, collections, and memories. Secrets, credentials, and vault contents are structurally excluded. Display name only — never user_id.
- **Workspace import** (`POST /v1/workspace/import?mode=`): Constant-time SHA-256 verification before any write. Conflict modes: skip, rename, overwrite. Fresh row IDs on import; incoming `user_id` fields ignored.
- **Storage health** (`GET /v1/ops/storage`, admin-gated): SQLite page count, page size, journal mode, WAL frame backlog (passive `wal_checkpoint`), last backup timestamp, last test-restore status. `POST /v1/ops/backup-now` (admin-gated) triggers immediate backup.
- **Desktop**: `StorageHealthCard` on the Usage tab (admin grid).
- **Mobile**: Workspace Export/Import section in Settings; `offline_cache.dart` (file-backed JSON read cache + outbox with explicit conflict badges on reconnect).

---

## Release Mechanics

- **Version**: `Cargo.toml` / `Cargo.lock` → `0.75.4`; `apps/serabot_mobile/pubspec.yaml` → `0.75.4+126`
- **New migrations**: `0061` through `0065` (5 new migrations)
- **New server modules**: `routine_pipelines.rs`, `doc_collections.rs`, `store_doc_collections.rs`, `extract_structured.rs`, `triage.rs`, `store_triage.rs`, `budget_policy.rs`, `store_budget_policy.rs`, `workspace_bundle.rs`, `store_workspace_bundle.rs`
- **New API modules**: `api/routine_pipelines.rs`, `api/collections.rs`, `api/triage.rs`, `api/budget.rs`, `api/workspace.rs`
- **New Desktop UI**: `ui_triage.rs`, `CitationDrawer` in `ui/markdown.rs`, `CollectionAssignments` in `ui_bots.rs`, `StorageHealthCard` in `ui_ops.rs`, pipeline components in `ui_workflows.rs`
- **New Mobile screens**: `triage_screen.dart`, `offline_cache.dart`, collection UI in library/bots/chat screens

### Verification Scope

- `cargo check --workspace --all-targets` — passes
- `cargo clippy --workspace --all-targets -- -D warnings` — passes
- `cargo fmt --all -- --check` — passes
- `cargo test --workspace --locked` — see test results
- Flutter: `flutter analyze` clean on new/modified files
- All tests use synthetic fixtures, wiremock HTTP responders, and in-memory/temp SQLite databases
- Live owner testing against production server instances and physical devices is still required before closing the manual owner checklist in `tasks/todo.md`

### Known Integration Notes

- P3's WhatsApp/Telegram send-path idempotency is not yet wired (ledger is ready; only `mail_send` is connected)
- P1's Desktop `PipelineCard` is a standalone component — not yet wired into `WorkflowsView`'s render tree
- P5's Desktop Settings export/import drawer not added (StorageHealthCard is on Usage tab; mobile has the full settings section)
- P2's `GET /v1/collections/{id}/bots/{bot_name}` ignores the `{id}` path param (returns all the bot's assignments)
