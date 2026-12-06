# Spec: Managed Python Workspace, Custom Tools Studio & Custom HTTPS MCP (`v0.75.0`)

Status: **approved and implemented in `0.75.0`** (`crates/serabot/src/python_runtime.rs`, `custom_tools.rs`, `api/custom_tools.rs`, `api/marketplace.rs`, `migrations/0058_custom_tools_and_mcp.sql`, `services/python_workspace/`).

---

## 1. Managed Python Workspace (`[python]` & `[pdf]`)

### Goal
Give every SeraBot member reliable access to Python PDF/Office/data/plotting libraries out of the box—without opening a general host shell or exposing server/member secrets.

### Configuration defaults (`crates/serabot/src/config.rs`)
- `[pdf]`:
  - `reportlab_enabled = true` (default enabled in `0.75.0`, also drives `pdf_patch` and `pdf_read(include_boxes)`)
  - `reportlab_auto_install = true`
  - `timeout_secs = 60` (`10..=180`), `libreoffice_preview = true`
- `[python]`:
  - `enabled = true`
  - `auto_install = true`
  - `allow_dynamic_packages = true`
  - `wheel_only = true` (`--only-binary=:all:` prevents untrusted `setup.py` execution during dynamic `pip install`)
  - `block_network = true` (installs `sys.addaudithook` socket guard at runtime)
  - `timeout_secs = 90` (`10..=300`)
  - `max_output_bytes = 26214400` (`25 MiB` default, `1 MiB..=100 MiB`)
  - `max_output_files = 20` (`1..=50`)
  - `max_stdout_chars = 32000` (`2000..=128000`)

### Preinstalled libraries (`services/python_workspace/requirements.txt`)
- PDF & rendering: `reportlab==4.2.5`, `pypdf==5.4.0`, `pdfplumber==0.11.5`, `pypdfium2==4.30.0`, `fpdf2==2.8.2`, `pillow==11.1.0`
- Office & markup: `python-docx==1.1.2`, `mammoth==1.9.0`, `markdown==3.7`, `beautifulsoup4==4.12.3`, `lxml==5.3.0`, `jinja2==3.1.5`, `openpyxl==3.1.5`, `xlsxwriter==3.2.2`, `python-pptx==1.0.2`
- Data, tables & visuals: `pandas==2.2.3`, `numpy==2.2.2`, `tabulate==0.9.0`, `matplotlib==3.10.0`, `qrcode==8.0`

### Tools & routes
- `python_run`: executes a script inside an ephemeral `tempfile::tempdir()` (`in/`, `out/`, `tmp/`) via `python -I` (`env_clear()` + minimal `RUN_ENV_ALLOWLIST`), reading up to 25 UID-checked `ArtifactStore` hashes or `user_inbox::resolve` paths (`<= 100 MiB`), optionally ensuring validated PEP 508 binary wheels (up to 10 per call), and staging outputs into `ArtifactStore` (plus best-effort `LibraryMirror`) after running filename/text policy scans, PDF active-content checks, and OOXML macro checks.
- `python_packages`: inspects workspace readiness or installs additional validated PEP 508 PyPI binary wheels under single-flight locking (`extra_packages.txt`).
- Page previews: `render_pdf_pages.py` renders PDF pages to PNG via `pypdfium2`.
- HTTP API: `GET /v1/python/status`, `POST /v1/python/install`.

### Security boundaries
- `services/python_workspace/runner.py` enforces `sys.addaudithook` before executing the script:
  - Child processes and `os.exec*`/`fork*` calls are unconditionally forbidden.
  - Filesystem writes/mutations (`open`, `os.open`, rename/unlink/mkdir/chmod/symlink) outside `work_dir` are forbidden.
  - Outbound sockets (`socket.connect*`, `urllib`, etc.) are blocked whenever `[python] block_network = true`.
- PEP 508 package validator rejects URL/VCS/path/editable/flag specs and enforces `[python] wheel_only = true`.

---

## 2. Custom Tools Studio (`custom.<slug>`)

Each member can author up to **50** reusable tools stored strictly UID-scoped in SQLite (`custom_tools (user_id, slug)` in migration `0058`). Slugs must match `^[a-z][a-z0-9_-]{1,39}$` and execute in the gateway under `custom.<slug>`.

### Backends
1. **`python`**: runs via `ManagedPythonWorkspace` with structured `args` passed in `ARGS` JSON, script cap `100,000` chars, policy scan on save, optional PEP 508 wheels, and timeout clamped to `[python]`.
2. **`http`**: outbound HTTPS webhook with:
   - `GET` / `POST` / `PUT` / `PATCH` / `DELETE` only, `https://` only, no embedded URL credentials, `1..=1024` char URL template, up to 20 headers (`<= 2048` chars each), body template `<= 64 KiB`.
   - `resolve_checked` + `PinnedAddresses` blocking localhost, `.local`, `.internal`, and private/link-local/loopback/reserved IPs on every hop (redirects disabled).
   - Safe template interpolation: URL placeholders percent-encode values; body placeholders JSON-escape values; `{{vault:<name>}}` secret interpolation is allowed **strictly in HTTP header values** (never in URLs or bodies), resolved from the acting user's Vault with output redaction (`Redactor`).
   - Response capped (default `64 KiB`, max `256 KiB`) and redacted.

### Gateway & approvals
- Management tools (`office`/always? per bot grant + gateway): `custom_tool_list`, `custom_tool_get`, `custom_tool_save` (approval-gated in `DESTRUCTIVE_TOOLS`), `custom_tool_delete` (approval-gated in `DESTRUCTIVE_TOOLS`).
- Executing `custom.<slug>`:
  - Write-flagged definitions (`read_only = false`, the default) **always require owner approval** with no standing `"always"` grant and no YOLO auto-approve.
  - Read-only definitions (`read_only = true`) execute cleanly through the gateway under policy scanning and audit logging.
- HTTP API (`crates/serabot/src/api/custom_tools.rs`):
  - `GET /v1/custom-tools`, `GET /v1/custom-tools/{slug}`, `PUT /v1/custom-tools/{slug}`, `DELETE /v1/custom-tools/{slug}`, `POST /v1/custom-tools/{slug}/test`.

---

## 3. Custom HTTPS MCP Servers & Bot Restrictions

- Members can register up to **20** per-user remote HTTPS MCP servers (`custom_mcp_servers (user_id, slug)` in migration `0058`) via `GET /v1/marketplace/custom`, `POST /v1/marketplace/custom`, and `DELETE /v1/marketplace/custom/{slug}` (API keys stored write-only in `UserSecrets`).
- Uses `manifest_from_custom_mcp` (`plugin_runtime.rs`) to construct a live `http` MCP manifest pinned to HTTPS + verified egress host + public-IP pinning; exposes `plugin.custom_<slug>.<tool>` and integrates into existing Marketplace install/enable/disable/per-tool-approval controls. Local `stdio` plugins remain blocked.
- Bot configuration (`BotRow` / `fleet_mutation` / `turn_loop` / Desktop Settings):
  - `packs`: persisted per-bot list of always-preloaded tool packs (`office`, `browser`, `image`, etc.).
  - `strict_tools = true`: limits a bot's allowed tools strictly to its explicit `tools` list (plus explicitly attached custom/plugin tools and its configured `packs`), disabling ambient `SHARED_TOOLS` and automatic `auto_preload_packs` expansion while still respecting `DESTRUCTIVE_TOOLS` approvals.

---

## 4. Custom Recurring Routines (`custom_<slug>`)

- Users can create scheduled prompts targeting a chosen enabled bot on **daily**, **weekdays**, **weekly**, or **interval** (`interval_minutes`) cadences (`api/routines.rs`, `scheduler.rs`, Desktop Workflows view).
- Routines run inside the owning user's UID-scoped runtime queue against the chosen target bot (`kind = "custom_<slug>"`).

---

## Verification Boundary
- Synthetic/unit/API tests verify Python runner audit hooks, PEP 508 validation, SSRF IP pinning, Vault header-only redaction, UID scoping, `strict_tools`/`packs` gating, and routine scheduling using synthetic scripts, wiremock HTTP servers, and in-memory SQLite.
- Live third-party webhooks, real external PyPI wheel installs against the owner's production host Python, and custom live HTTPS MCP endpoints are unverified until exercised by the owner.
