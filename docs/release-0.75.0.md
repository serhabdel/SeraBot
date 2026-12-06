# Release 0.75.0 — Chat Scroll Stability, Managed Python Workspace, Custom Tools & MCP Studio, Routines & Opt-in Rust LSP

## 1. Chat Interface Scroll Stability (Desktop & Mobile)
- **Desktop Dioxus (`chat_scroll.rs`, `chat_feed.rs`, `ui/chat.rs`, `ui/chat_feed_view.rs`, `system.css`):** Anchors scroll reliably during streaming deltas, optimistic turn reconciliation (`opt-*`), window resizes, and long-chat jumps without stealing manual scrollback position when the user is reading earlier turns.
- **Mobile Flutter (`apps/serabot_mobile/lib/chat_scroll.dart`, `screens/chat_screen.dart`):** Preserves scroll anchor stability across live message updates and streams, covered by `test/chat_scroll_test.dart`.

## 2. Default-Enabled ReportLab & Managed Python Workspace (`[pdf]`, `[python]`)
- **ReportLab enabled by default (`config.rs`, `pdf_reportlab.rs`, `pdf_ops.rs`):** `PdfConfig.reportlab_enabled` now defaults to `true`, enabling rich ReportLab `pdf_build`, `pdf_patch`, and `pdf_read(include_boxes)` out of the box (configurable back to pure Rust with `[pdf] reportlab_enabled = false`).
- **Managed Python Workspace (`python_runtime.rs`, `services/python_workspace/`):**
  - Preinstalled pinned environment in `<data_dir>/python_workspace/venv` (`requirements.txt`: `reportlab`, `pillow`, `pypdf`, `pdfplumber`, `pypdfium2`, `fpdf2`, `python-docx`, `mammoth`, `markdown`, `beautifulsoup4`, `lxml`, `jinja2`, `openpyxl`, `xlsxwriter`, `pandas`, `numpy`, `tabulate`, `python-pptx`, `matplotlib`, `qrcode`), warmed cleanly when configured (`[python] enabled = true`, `auto_install = true`).
  - **`python_run` & `python_packages` tools:** Runs scripts inside isolated `python -I` ephemeral tempdirs (`in/`, `out/`, `tmp/`) with cleared env, `sys.addaudithook` blocking child processes, writes outside `work_dir`, and outbound sockets when `block_network = true`, plus dynamic PEP 508 binary-wheel installation (`--only-binary=:all:` by default) and full policy/PDF/OOXML scanning before staging artifacts into `ArtifactStore` and `LibraryMirror`.
  - **`render_pdf_pages.py` & `image_edit.rs` / `image_ops.rs`:** `pypdfium2==4.30.0` page rendering plus enhanced `python-workspace` Office skill (`skills/packs/office/python-workspace/SKILL.md`, `bots/{main,maker,analyst}.toml`, `prompts/{main,maker,analyst}.txt`).
  - **API (`api/custom_tools.rs`):** `GET /v1/python/status`, `POST /v1/python/install`.

## 3. Custom Tools Studio, Custom HTTPS MCP Servers & Bot Governance (`0058_custom_tools_and_mcp.sql`)
- **Per-user Custom Tools Studio (`custom_tools.rs`, `api/custom_tools.rs`, `store.rs`):**
  - Up to `50` UID-scoped `custom.<slug>` tools backed by either sandboxed `python` scripts (`ManagedPythonWorkspace`) or SSRF-pinned HTTPS webhooks (`resolve_checked` + `PinnedAddresses`, no redirects, URL percent-encoding / JSON body escaping, header-only `{{vault:<name>}}` secrets with output redaction, 64 KiB default / 256 KiB cap).
  - Gateway management tools: `custom_tool_list`, `custom_tool_get`, `custom_tool_save` (approval-gated), and `custom_tool_delete` (approval-gated). Write-flagged `custom.<slug>` tools (`read_only = false`) always ask owner approval with no standing grant and no YOLO auto-approve.
  - Endpoints: `GET /v1/custom-tools`, `GET|PUT|DELETE /v1/custom-tools/{slug}`, `POST /v1/custom-tools/{slug}/test`.
- **Custom HTTPS MCP Servers (`api/marketplace.rs`, `plugin_runtime.rs`):**
  - Per-user custom remote HTTPS MCP registration (`GET/POST /v1/marketplace/custom`, `DELETE /v1/marketplace/custom/{slug}`, up to 20 per member) reusing `manifest_from_custom_mcp` with HTTPS-only egress, public-IP pinning, and write-only API keys in `UserSecrets`. Local `stdio` plugins remain blocked.
- **Bot `strict_tools` & `packs` (`fleet.rs`, `fleet_mutation.rs`, `api/bots.rs`, `runtime/turn_loop.rs`):**
  - Per-bot `packs` persists always-loaded tool packs, and `strict_tools = true` locks a bot strictly to its declared tools and packs (skipping ambient `SHARED_TOOLS` and automatic `auto_preload_packs`).
- **Desktop Studio (`ui_custom_tools.rs`, `ui_marketplace.rs`, `ui_settings.rs`, `ui/settings_view.rs`):**
  - Added **Settings → Tools** (`SettingsSection::Tools`) with Python package manager, Custom Tools editor/test runner, and local Rust LSP configuration; added Custom HTTPS MCP management in **Marketplace**; added `Strict tools only` and `Always-loaded tool packs` in bot advanced settings.

## 4. Custom Recurring Routines
- **Server & Desktop (`scheduler.rs`, `api/routines.rs`, `store.rs`, `workflows.rs`, `ui_workflows.rs`):**
  - Added `custom_<slug>` user-authored recurring routines supporting `daily`, `weekdays`, `weekly`, and `interval` (`interval_minutes`) schedules targeting any enabled bot, with full Desktop Workflows sheet creation and schedule formatting.

## 5. Opt-in Desktop Local `rust-analyzer` LSP (`lsp.rs`, `ui_projects.rs`)
- **Desktop-only opt-in code intelligence (`UiPrefs.lsp_enabled`, off by default):** Starts local `rust-analyzer` over stdio with cleared env and an explicit `ALLOWED_METHODS` allowlist (`initialize`, `didOpen`, `didChange`, `didSave`, `hover`, `definition`, `references`, `rename`, `publishDiagnostics`), merges live diagnostics into Projects **Problems**, supports Hover / Definition / References navigation, and gates multi-file Rename behind diff preview + `PUT /v1/projects/{slug}/files/{*path}`.

## Verification Boundary
- **Verified automatically with synthetic fixtures:** Rust unit/API/integration suites (`SERABOT_TEST_MODE=1 cargo test --workspace --locked`), Python runner `pytest` (`services/python_workspace/tests/test_runner.py`), fake-LSP client tests (`lsp.rs`), Flutter analyzer & `chat_scroll_test.dart`, and `ui-check` / `clippy -D warnings` / `rustfmt` gates.
- **Requires live owner verification:** Real PyPI wheel downloads and custom webhook/HTTPS MCP endpoints on the production host, live `rust-analyzer` on the owner's Windows desktop against a real Rust workspace, and real chat rendering in the Windows Desktop & Android apps.
