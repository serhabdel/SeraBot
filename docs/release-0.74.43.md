# SeraBot 0.74.43 — The Grand Unification & Polish Release

Release `0.74.43` unifies Server, Desktop, Mobile, and Services across seven pillars:

## 1. Server Core, Streaming & Productivity API
- **True SSE token streaming & telemetry:** Added `turn.delta` incremental SSE streaming across `llm.rs`, `llm/wire_calls.rs`, and `runtime/turn_loop.rs`, plus `model`, `provider`, `input_tokens`, `output_tokens`, `cached_tokens`, and `latency_ms` on `turn.completed`.
- **SQLite FTS5 & Hybrid RAG (`0055_fts_and_productivity.sql`):** Added `messages_fts`, `chunks_fts`, `prompt_templates`, `routine_runs`, and `library_meta` tables; upgraded `retrieval.rs` to blend `chunks_fts` BM25 with E5 semantic vectors; upgraded `search_conversations` to `messages_fts`.
- **Routines, Mail Pool & Voice:** Activated `prompt`, `weekdays`, `weekly`, `interval`, per-routine timezones, and `GET /v1/routines/{name}/runs`; added per-`(user_id, account)` IMAP connection pooling and batched `UID FETCH` in `mail.rs`; implemented `CompositeNotifier::send_voice` and `ApiNotifier::send_voice` (`voice.reply` SSE event) plus `POST /v1/audio/speak`.
- **Documents, Prompts, Skills, Library & Export:** Mounted `/v1/documents*`, `/v1/prompts*`, `/v1/skills/{id}`, `/v1/library/{hash}*` (`PATCH`/`DELETE`/`index`/`attach`), `/v1/conversations/{id}/export`, and `temperature` on `PUT /v1/bots/{id}`. Enforced `user_owns_artifact` across `docx_ops`, `workbooks`, `pptx_ops`, and `pdf_ops`, and fixed `browser_fill_credentials` / `browser_account_status` in tool registries.

## 2. Desktop Command Center, Admin & Hygiene
- **Home / Today (`ui_home.rs`):** Pinned at the top of the left nav rail while keeping **Chat** as the default launch screen.
- **Safety, Members & Audit (`ui_members.rs`, `ui/approvals.rs`):** Mounted `ApprovalsView` + Standing Grants under Settings -> `Approvals & Grants`, and added admin-only `Members` (invite generator, member enable/disable, admin grant revocation) and `Audit log` views.
- **Cleanup & CSS Hygiene:** Removed orphaned `crates/serabot-desktop/src/acp/` and `assets/claude-code.css`, removed all `backdrop-filter: blur(...)`, migrated hard-coded `px` font sizes to `--fs-*` tokens, synced `SPECIALIST_TOOLS`, and scrubbed dead `elevenlabs_key_*` entries.
- **Desktop UX Polish:** Pinned-chip jump-to-message, `"Branched"` breadcrumb + `HeaderModelChip` on branched specialist chats, Library `Attach to chat` / `Index for RAG` / `Delete` actions, Claude `Start Gateway` button, Browser Dock duplicate Reload fix, persistent Mail Inbox unread badge, and `.sheet.open` shortcut guard.

## 3. Mobile Flutter 10-Release Parity (`0.74.43+117`)
- Fixed `ArtifactPreview.fromJson` and `parseSpreadsheetSheets` contract drift.
- Added `ask_user` / `request_secret` cards, pinned strip + branch, `turn.context` meter, `turn.delta` streaming, per-reply `turn_id` traces, `before`/`has_more` pagination, `/v1/handoffs` retry/auto-approve, voice cancel/timer/retry/`replyMode`, persisted `queued` drafts, `0.74.42` + `0.74.14` Mail parity, `0.74.40` + `0.74.43` Library parity, `BrowserScreen`, and universal `QuickJumpSheet`.

## 4. Python Services Hardening
- Hardened `services/pdf_builder/build_pdf.py` (NaN/Inf/negative bar guards, `MAX_IMAGE_PIXELS` cap, Unicode TTF font discovery) with `12/12` passing pytest tests, and documented all 12 `services/claude_gateway` routes in `services/claude_gateway/README.md`.
