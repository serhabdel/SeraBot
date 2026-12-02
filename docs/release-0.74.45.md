# Release 0.74.45 — Chat Workspace Staging, Existing-File Editing & Two-Tier Self-Managing Memory

## 1. Server-Side Chat Workspace & Attachment Routing
- **Migration `0056_memory_scope_and_workspace.sql`**: Adds `chat_attachments.artifact_hash` so every uploaded chat attachment is staged in the server's `ArtifactStore` alongside its UID-scoped inbox path.
- **No more PC/OneDrive/Project detours**: `attachments::render_for_model_parts` no longer emits `project_list`/`project_file` nudges, separates file metadata (`artifact` + `inbox path`) from untrusted text excerpts, and `AUTONOMY_RULES` restricts `local_*`, `onedrive_*`, and `project_list` to explicit owner requests.
- **Multi-turn workspace continuity**: Turn 2+ system prompts include `[Conversation workspace files]`, and `conversation_library` returns an `attachments` list with `artifact_hash` and `inbox_path`.

## 2. High-Fidelity Existing-File Editing
- **Excel (`xlsx_edit`)**: Added `path` (inbox) resolution plus `set_range_values`, `find_replace`, `unmerge_cells`, `clear_range`, and `auto_fit_columns`.
- **Word (`docx_edit`)**: Added `path` resolution plus run-preserving `find_replace`, `set_table_cell`, `add_table_row`, `delete_table_row`, and `insert_table`.
- **PowerPoint (`pptx_edit`)**: Added `path` resolution plus `find_replace`, `duplicate_slide`, and `set_notes`.
- **PDF (`pdf_read(include_boxes)` + `pdf_patch`)**: Extended `services/pdf_builder/requirements.txt` with pinned `pypdf==5.4.0` and `pdfplumber==0.11.5`, added `services/pdf_builder/patch_pdf.py`, exposed line bounding boxes in `pdf_read(include_boxes=true)`, and added `pdf_patch` (`whiteout_and_write` by `rect` or `find_text`, `add_text`, `add_textbox`, `add_image`, `insert_pages`).

## 3. Two-Tier Scoped & Self-Managing Agentic Memory
- **Two-tier scope (`general` | `bot`) & TTL (`expires_at`)**: Migration `0056` adds `memories.scope` and `memories.expires_at`. Recall automatically expires due memories and surfaces `general` facts plus the active bot's own `bot`-scoped facts (`memory_search(scope="all")` remains available for cross-bot lookup).
- **Agent self-management**: `memory_save` and `memory_update` accept `scope` and `expires_in_days`; new `memory_consolidate` tool expires due facts, deduplicates near-identical memories within the same scope, and decays stale low-importance extracted facts.
- **Context-aware extraction & conflict tuning**: Post-turn extraction (`runtime/extract.rs`) sees existing visible memories and supports `add`, `update`, and `retire` (holding extracted updates to `explicit` memories as `pending`), while `runtime/conflicts.rs` tunes `NEIGHBOUR_SIMILARITY` to `0.78` and enforces scope isolation.
- **API & Desktop UI**: `/v1/memories` supports `scope` filtering and returns `scope`/`expires_at`; Desktop Memory cards display `Bot-only` and `Expired` chips.
