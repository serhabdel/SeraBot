<p align="center">
  <img src="crates/serabot/assets/brand/serabot-logo-512.webp" alt="SeraBot" width="160">
</p>

<h1 align="center">SeraBot</h1>

<p align="center">A self-hosted team of AI bots for a small, trusted circle.<br>
Deterministic Rust around bounded LLM calls.</p>

---

## What it is

SeraBot (`0.75.8`) is an invitation-only, multi-user self-hosted agent built as **one Rust binary** and **one SQLite/WAL database**. Each invited member signs in with Microsoft OIDC and gets an isolated, UID-scoped workspace—chats, bot fleet, skills, memory, documents, project folders, AI provider accounts, connectors, and an encrypted vault. Nobody can read another member's data or credentials.

| Part | Stack | What it does |
| --- | --- | --- |
| **Server** ([`crates/serabot`](crates/serabot)) | Rust + Axum + SQLite/WAL | Multi-user API, `GET /v1/overview` command center, risk-tiered approvals, emergency automation freeze (`/v1/automation/{freeze,thaw}`), deterministic safety eval bench (`/v1/evals`), conditional HTTP `304` watcher caching & source stagger, bot runtime & handoffs, tool gateway + boundary rules, filterable audit + CSV export, scheduler + circuit breaker, document/browser/RAG/Python workspace pipelines |
| **Windows desktop** ([`crates/serabot-desktop`](crates/serabot-desktop)) | Rust + Dioxus Desktop (WebView2) | Primary console: Today command center (`Overview`) + Automation Freeze, chats, 3-pane Mail workspace, grouped Settings hub (Safety Boundaries, Guardrail Evals, Prompt Templates, Tools & Learning Queue with Edit-before-Approve, Custom Tools Studio), workflows `304` telemetry & `Reset & Resume`, 14 tool packs, risk-badged approval cards, Library, Projects + opt-in local Rust LSP, live browser view, Vault, Usage Insights, local folders, ACP Claude Code, network relay |
| **Windows desktop, Rune edition** ([`crates/serabot-desktop-rune`](crates/serabot-desktop-rune)) | Rust + [Rune](https://github.com/anomalyco/rune) (native GPU drawing, no WebView2) | The same app with a rewritten interface, installed next to the first one with its own sign-in and updates. Both are maintained until one is chosen ([`docs/specs/desktop-rune.md`](docs/specs/desktop-rune.md)) |
| **Android app** ([`apps/serabot_mobile`](apps/serabot_mobile)) | Flutter | Full server parity with Desktop: Today Command Center (`Overview`) + Automation Freeze, Guardrail Evals, Memory Hub & Review Queue, Prompt Library, Action Boundaries + Turn Safety Limits + Dry Run, Standing Grants management, Proposed Skills (Approve / Edit / Dismiss), Audit Trail + CSV export, Tools Studio (Custom Tools, Python Packages, Custom MCP), `strict_tools` & 14 tool packs, routine auto-pause `Reset & Resume` / Run History / Custom Routines / `304` source pills, risk-badged approvals + conversation Markdown/JSON export, interactive Mail, Library, traces, costs & jobs |
| **Telegram** | Bot API (long-poll) | Per-user linked chat (`/start <code>`), voice notes, `/auto` · `/voice` · `/text` replies, file delivery, and ops alerts |
| **WhatsApp linked device** | `whatsapp-rust` (unofficial) | Opt-in spare-number linked device per member (`enabled = true` by default); allowlisted 1:1 chats routed to the `whatsapp` bot |

---

## Highlights

### Bots, teamwork & model routing

- **22-bot fleet with built-in fallback:** Seeds 15 default bots per user from [`bots/`](bots/) and [`prompts/`](prompts/) (`main`, `analyst`, `maker`, `watcher`, `legal`, `comptable`, `auditor`, `marketer`, `markets`, `courier`, `whatsapp`, `inbox`, `jobfinder`, `hostinger`, `mailbox`) plus 7 catalog-only marketplace bots (`researcher`, `writer`, `translator`, `planner`, `support`, `product`, `tutor`), with compiled-in fallback in [`shipped.rs`](crates/serabot/src/shipped.rs) and 41 shipped skills in [`skills/`](skills/).
- **Bounded orchestration:** `main` is the only orchestrator and fans out up to 16 parallel `delegate` handoffs per turn (or bots collaborate via `ask_teammate`), tracked in an idempotent `handoffs` ledger with automatic `failed_resumable` resume, `waiting_model` parking, and context compaction.
- **Per-bot `strict_tools` & persistent `packs` (`0.75.0`):** Each bot stores explicit always-loaded tool packs (`packs`) and an optional `strict_tools` toggle that locks allowed tools to the bot's declared tools + configured packs (skipping ambient shared tools and auto-preloads).
- **Fleet management tools:** `main` can inspect (`bot_list`, `bot_read`, `model_list`, `handoff_status`) and—with per-call owner approval—adjust routes, delegates, and retries (`bot_set_route`, `bot_set_enabled`, `bot_set_delegates`, `subagent_retry`) via one audited `fleet_mutation` path that never widens tool/egress permissions.
- **Per-user provider accounts & route chains:** Multiple sealed accounts per member across OpenAI-compatible providers (`mistral`, `deepseek`, `minimax`, `minimax-cn`, `openai`, `groq`, `together`, `fireworks`, `openrouter`, `xai`, `cerebras`, `moonshot`, `perplexity`), `anthropic`, `muse-code`, `google-antigravity`, `openai-codex`, `github-copilot`, and `opencode-go`/`opencode-zen`. Each bot carries a head route + up to 2 fallbacks with single-flight token refresh, cooldown/quota holds, live router swaps (`RouterHandle`), and model-aware thinking levels (`off` to `max` in [`thinking.rs`](crates/serabot/src/thinking.rs)).

### Chat experience

- **Per-reply turn traces & memory attribution:** Each assistant reply owns its collapsed step trace (`turn_trace.rs`), including recalled, saved, held, and superseded memories (`turn.memory`), auto-expanding on failures or pending approvals.
- **Live heartbeat, `needs_review` recovery & context meter:** `turn.progress` (15 s heartbeat) keeps Desktop and Mobile indicators live during slow reasoning turns, `needs_review` surfaces explicit recovery actions without blind retries, `turn.context` drives a live context-window meter, and Stop aborts in-flight calls immediately via `CancellationToken`.
- **Desktop & mobile chat ergonomics:** Virtualized feed with stabilized stream/optimistic scroll anchoring (`chat_scroll.rs` & Mobile `chat_scroll.dart`), runs sidebar, composer queue with persisted drafts/steer/`@bot` mentions, multimodal image vision across all four wire transports + inline Office excerpts, drag-and-drop uploads, unified `ApprovalCard`, Markdown export, `Ctrl+K` command palette, and cross-chat + per-bot Library (`Attach to chat`).
- **0.74.14 UX wave:** a redesigned **Mail** window (conversations, snippets, bulk actions, Undo for archive/delete/move/send, snooze, saved searches, search operators, draft autosave, recipient suggestions, keyboard shortcuts, resizable panes), a model picker with fuzzy search and favorites, Settings search, and one shared focus ring ([notes](docs/release-0.74.14.md)).
- **0.74.1–0.74.12 UI redesigns:** Streamlined 7-item left rail + grouped **Settings** hub, dedicated 3-pane **Mail** workspace, redesigned **Conversation history** (grouped history + full-text message search via `/v1/conversations/search`), **Workflows**, **Projects**, **Memory**, **Tasks / Kanban / Calendar**, **Library** (Desktop + Mobile), and unified **ApprovalCard**.

### Memory

- **Hybrid keyword + semantic recall:** Combines BM25 matching with local E5 embeddings per fact (`memory_vectors.rs`, using `[embeddings]`) and optional Mem0 Platform recall (`conn.mem0`).
- **Write-time contradiction check:** After owner turns save facts (`runtime/conflicts.rs`), a bounded check retires older contradicted facts (`superseded`, restorable) or holds extracted guesses that conflict with owner-written facts for review.
- **Weekly memory review:** Surfaces up to 10 contradicted, duplicated, or stale memories for keep/edit/merge/delete curation on the Memory page.

### Documents, Python workspace & deliverables

- **Cited RAG & Office suite:** Local chunking + E5 vector retrieval (`rag_search`, `document_index`), plus deterministic read/inspect/edit/build tools for Word (`.docx`), Excel (`.xlsx`), PowerPoint (`.pptx`, `deck_build` via `deckcraft-pptx`), and PDF (`pdf_ops.rs` + default-enabled ReportLab `pdf_build` / `pdf_patch`).
- **Managed Python Workspace (`0.75.0`, [`docs/specs/python-workspace-and-custom-tools.md`](docs/specs/python-workspace-and-custom-tools.md)):** Runs `python_run` and `python_packages` in an isolated `python -I` venv (`services/python_workspace/`) pre-populated with ReportLab, pypdf, pdfplumber, pypdfium2, fpdf2, python-docx, mammoth, markdown, beautifulsoup4, lxml, jinja2, openpyxl, xlsxwriter, pandas, numpy, tabulate, python-pptx, matplotlib, and qrcode, plus dynamic PEP 508 binary wheels (`--only-binary=:all:`), `sys.addaudithook` no-subprocess/no-socket/workspace-containment guards, and policy/PDF/OOXML output scanning.
- **Custom Tools Studio (`0.75.0`):** Per-user `custom.<slug>` Python scripts or SSRF-pinned HTTPS webhooks with Vault header secrets (`custom_tool_list`/`get`/`save`/`delete`, `/v1/custom-tools*`, Desktop **Settings → Tools**), keeping write-flagged custom tools strictly owner-approved.
- **OCR & audio:** Automatic Mistral OCR fallback and embedded JPEG/PNG page extraction (plus `pypdfium2` rendering) for scanned PDFs; Voxtral transcription, audio understanding, and TTS voice replies (`/auto`, `/voice`, `/text`, falling back to the member's own Mistral account).
- **Image tools & research reports:** Non-destructive server tools (`image_crop`, `image_rotate`, `image_adjust`, `image_compress`, `images_to_pdf`, `pdf_to_images` with EXIF rotation and metadata stripping) and `research_report_build` for cited Word/PDF reports backed by 10–20 read sources.

### OneDrive

- Per-user Microsoft Graph OAuth (PKCE), scoped strictly to each member's own drive.
- **0.74.1 improvements:** Browse the entire own drive from the root, search files, inspect recent files and file metadata (`info`), import a file and read it with the matching document/media tool, and run approval-gated uploads to the dossier or a chosen folder.

### Browser automation

- **Per-user server browser:** Isolated headless Chromium profiles (`provider = "spawn"`, up to 8 profiles per user) with live screenshot streaming and one-click human takeover/handback in the desktop Browser tab.
- **Reliable interaction:** Actionability checks before clicks/typing, automatic cookie/consent banner dismissal (`auto_dismiss_banners`), role/text locators (`browser_find`, `browser_wait`, `browser_select`, `browser_check`, `browser_scroll`, `browser_hover`), light resource mode, and host-bound Vault autofill (`local`, `1Password`, `Proton Pass`—values never leave the server to the model).
- **0.74.1 download & PDF improvements:** Browser downloads that open directly in the PDF viewer, download by URL inside the member's authenticated browser session, save the current document, and provide a next-step reader hint; `browser_upload` and `browser_forget_logins` remain approval-gated.

### Projects workspace

- **Contained project folders:** Organizes files under `<inbox>/<user>/projects/<slug>/` with path-traversal/symlink containment and attachment relocation tracking.
- **0.74.1 Projects page & code workspace:** Redesigned Projects page featuring a **file tree**, a caret-stable **editor** with line-number gutter saving via `PUT /v1/projects/{slug}/files/{*path}`, a per-project **check harness** (`diagnostics.rs`, allowlisted `cargo`/`rustc` without a shell, 2 MB output cap, 120 s timeout, approval-gated `project_check` tool), and a **Problems panel** with click-through to the exact diagnostic file and line.
- **Opt-in desktop `rust-analyzer` LSP (`0.75.0`, [`docs/specs/lsp-workspace.md`](docs/specs/lsp-workspace.md)):** Off by default (`Settings → Tools`); when enabled on the desktop console against a chosen local workspace folder, starts local `rust-analyzer` over stdio (cleared env, `ALLOWED_METHODS` allowlist) for live diagnostics merged into Problems, hover, go-to-definition, references, and rename diff preview applied strictly through `PUT /v1/projects/{slug}/files/{*path}`.
- **On-demand tool packs (`0.74.46` / `0.75.1`):** Twelve heavy tool suites (`office`, `browser`, `image`, `local`, `mail`, `cloud`, `social`, `projects`, `jobs`, `vault`, `fleet`, `routines`) load on demand via `pack_list`/`pack_load` with deterministic turn preloading and conversation persistence ([spec](docs/specs/tool-packs.md)).

### Workflows, routines & skill learning

- Active multi-step checklist plans (`/v1/workflows/*`) resumable by the orchestrator, plus per-user scheduled and **custom recurring routines** (`custom_<slug>` on daily, weekdays, weekly, or interval schedules via `/v1/routines/*` or conversational `routine_*` tools in the `"routines"` pack)—backed by the **Workflows** page, a **3-strike auto-pause circuit breaker** (`routine.auto_paused` alert + Desktop pause banner), and review-gated **Proposed Skills (Learning Queue)** (`skill_propose`, `/v1/skills/proposals/*`, **Settings → Tools**).

### Jobs (`jobfinder`)

- **First-chat interview & site watcher:** Configures a per-user job profile (roles, cities/remote, sector, languages, exclusions, frequency, optional OneDrive tracker/CV folder) and watches Moroccan job sites (`emploi-public.ma`, `alwadifa-maroc.com`, `anapec.org`, `rekrute.com`, `emploi.ma`, `dreamjob.ma`, `stagiaire.ma`, `marocannonces.com`) plus up to 10 user-added sources, respecting `robots.txt` on scheduled runs.
- **Application pipeline:** Tracks `saved` → `applied` → `interview` → `offer` / `rejected`, turns concours deadlines into tasks, and updates the member's OneDrive Excel tracker (with approval-gated upload). *(Built-in listing URLs/parsers are tested against synthetic fixtures only; verify live sites on your server.)*

### Morning brief & email triage

- **Morning brief (`brief/morning.rs`):** Daily member summary (on by default, `06:00 UTC`) covering deadlines, calendar events, due tasks, new job matches, Outlook mail subjects, monthly spend vs. budget, and recent alerts.
- **Email triage:** Daily opt-in `inbox` bot pass (off by default, `07:00 UTC`) grouping the last 24 hours of mail into important / needs reply / FYI / noise and drafting replies; sending remains approval-gated.

### Integrations & marketplace

- **Schema v2 & Custom HTTPS MCP Marketplace (`/v1/marketplace/*`):** Installed/enabled `http` MCP plugins—including up to 20 per-user custom remote HTTPS MCP servers (`POST /v1/marketplace/custom`, Desktop Marketplace)—expose `plugin.<slug>.<tool>` through the gateway with public-IP pinning, egress allowlists, MCP OAuth (`mcp_oauth.rs`: RFC 9728/8414 discovery, CIMD/DCR, PKCE S256, RFC 7009 revoke), write-only API keys, multi-account support, per-tool enable/approval switches, and `suggest_marketplace_app` chat cards.
  - Fourteen real remote OAuth manifests live in [`plugins/`](plugins/) (18 total catalog entries including `*.example.invalid` placeholders, tested with synthetic wiremock fixtures and unverified live).
  - Placeholder manifests (`*.example.invalid`) and `stdio` plugins stay blocked.
- **Library (0.74.9):** image cards with real thumbnails and a full image viewer (zoom, prev/next) on desktop and mobile, in-app previews for PDF (existing viewer) plus PowerPoint (slide titles/text) and Excel (sheet names + first rows) via `GET /v1/library/preview-doc`, and **Open with default app** for every item (desktop: OS default opener; mobile: system share sheet) alongside Show in Explorer / Save to Downloads. The 0.74.8 page (tabs, search, date & sort, upload) still stands — every file the bots made in any chat plus your own uploads via `/v1/library*`, mirrored by default to your OneDrive (`SeraBot Library` folder; `social_extract` image downloads land there too). `[library]` in the server config turns it or the mirror off.
- **Native connectors:** GitHub App device-flow connector (`github.*`), native per-user **SMTP/IMAP Mail** (`mail_send` approval-gated with attachments, configurable sender display name/`Reply-To`, RFC/anti-spam MIME hardening & per-account signature, `mail_list`, `mail_read` with attachment listing, `mail_folders`, `mail_search`, approval-gated `mail_flag`/`mail_move`/`mail_delete`, and pre-send + DNS deliverability checks over hand-rolled `tokio-rustls` wire clients via `/v1/mail/*`, multi-account since 0.74.4 with an optional `account` label per mailbox, plus a desktop mail window that appears only while a mailbox is connected — e.g. Hostinger), dedicated `hostinger` (single Hostinger mailbox) and `mailbox` (multi-account) bots, Google Drive/Sheets/Calendar/Gmail, Outlook & Outlook Calendar, Notion, AgentMail, Todoist, Slack, Exa, WhatsApp Business Cloud API, ElevenLabs MCP, Firecrawl, Tavily, **`social_extract`** (social media extractor: post metadata + image/video URLs + optional artifact download, granted to every bot), and **Composio** (per-user `ak_` / `uak_` / `ck_` Connect MCP keys).

### Claude Code via ACP (desktop-only exception)

- Integrates `@agentclientprotocol/claude-agent-acp` directly into per-bot desktop chat using the member's own Node.js 22+ and Claude login ([`docs/specs/claude-code-acp.md`](docs/specs/claude-code-acp.md)).
- Runs **only on the Windows desktop** (never on the server), confined to one chosen allowed local folder, with a filtered child environment, `@`-file mention autocomplete, image blocks, no terminal capability, and explicit **Allow** / **Decline** cards for every edit or command (no `"always"` grant).

### Messaging (Telegram & WhatsApp)

- **Telegram:** Members link their own Telegram chat with a one-time `/start <code>` token. `telegram_reply_file` replies in-thread without approval; `telegram_send_document` delivers to the member's own linked chat without a card while `"send files to my own chats without asking"` is enabled (default, 50/day cap, audited as `delivery.own_chat`).
- **WhatsApp linked device:** Uses `whatsapp-rust` (unofficial client—use a spare number; enabled by default, turn off via `[whatsapp_link] enabled = false`). Strictly limited to allowlisted 1:1 chats (no groups, contacts, or pre-pair history), routed solely through the `whatsapp` bot (`ask_teammate` reaches other bots). Handles voice-note transcription, `/auto` voice replies, photo batching (up to 10 photos in 8 s) with OCR/image-to-PDF tools, `whatsapp_link_send` and `whatsapp_link_reply_file` (allowlist-only, 6/min and 100/day caps), and idle presence (`presence_idle_secs`).

### Computer control with DeskDive (desktop-only exception)

- A bot can see (`pc_observe`) or use (`pc_act`) your own PC through a pinned release of [DeskDive](https://github.com/lymvista/DeskDive), which you install from the desktop settings ([`docs/specs/deskdive-computer-control.md`](docs/specs/deskdive-computer-control.md)).
- Only you, at the PC, can start a session: one bot, view or control, 5 to 30 minutes. Every action asks for approval, screenshots stay in memory, and you can stop it from the desktop or the phone.

### Desktop network relay

- Opt-in per provider (`google-antigravity`, Gemini API, Anthropic, OpenAI) under **Settings → Local folders**, allowing model requests to egress via the member's open Windows desktop ([`docs/specs/desktop-network-relay.md`](docs/specs/desktop-network-relay.md)).
- End-to-end TLS between server and provider (the desktop relays encrypted bytes only), fixed port-443 host allowlists on both sides, desktop DNS private/loopback/link-local refusal, per-member loopback CONNECT proxy token, audited per stream (`relay.tunnel`), and instant failover when the desktop is offline.

### Ops, insights, backups & cost tracking

- **Alerts (`ops.rs`):** Sends member alerts (model failover streaks, expired provider sign-ins, mid-turn PC tunnel drops) and owner alerts (disk ≥ 90%, memory ≥ 92%, backup failure) to Telegram or one allowlisted WhatsApp chat, with a 6-hour cooldown and zero message-content leakage.
- **Nightly encrypted backups:** Runs `VACUUM INTO` daily (`03:00 UTC` default), encrypts with `age` (`data/backups/serabot-*.db.age`), verifies with an automated temporary decrypt + `PRAGMA integrity_check`, retains the last 7 copies, and optionally uploads to OneDrive `Backups`.
- **Usage Insights & Bot Health:** Tracks turns per channel (`desktop`, `mobile`, Telegram, WhatsApp, API, schedules), PC tunnel bytes/hosts, per-model latency (avg/p95) and failover counts, 24-hour in-memory server CPU/memory sparklines (owner), per-bot health flags, and a Monday weekly digest.
- **Costs, budgets & plan pricing:** Records input, **cached**, and output tokens separately against an owner-editable USD/M price table (with unverified starting estimates in [`config/suggested_prices.json`](config/suggested_prices.json)), triggers 80%/100% monthly budget alerts, and compares consumer plan sign-ins against API-equivalent spend.

---

## Security model

| Control | How it works |
| --- | --- |
| **UID scoping** | Every user-owned store method takes the acting `user_id`; there is no unscoped query path to member chats, bots, memories, files, approvals, or credentials. |
| **Gateway-first execution & boundaries** | All tool calls pass through [`gateway.rs`](crates/serabot/src/gateway.rs) for allowlisting, deny-before-allow Action Boundary Rules ([`boundaries.rs`](crates/serabot/src/boundaries.rs), overriding YOLO and standing grants), policy scanning, approval enforcement, and filterable/exportable audit logging. |
| **Bound approvals** | Destructive tools (`DESTRUCTIVE_TOOLS` in [`docs/approvals.md`](docs/approvals.md)) present a plain-English approval headline with collapsed technical details and bind user, canonical arguments, destination, artifact hash, policy version, and expiry. Unknown external outcomes move to `needs_review` instead of blind replay. |
| **Envelope & age secrets** | Server secrets live in an `age`-encrypted store; per-member tokens, API keys, and Vault values use `chacha20poly1305` with per-user DEKs wrapped by `private/master.key` (0600). Secrets are write-only—the admin sees audit records but can never read member secrets. |
| **Outgoing blocklist** | `private/blocklist.txt` scans outgoing messages, quotes, filenames, deck specs, rendered PDF text/metadata, and outbound model requests. |
| **Untrusted content & containment** | Tool, web, document, and model outputs are treated strictly as untrusted data. File tools stay contained inside per-user inboxes, project folders (no symlinks/`..`), or desktop-enforced local folder grants. |

---

## Architecture

```mermaid
flowchart LR
  subgraph Clients
    D["Windows Desktop (Dioxus)"]
    M["Android App (Flutter)"]
    TG["Telegram / WhatsApp Link"]
    W["Web Console (/login, /healthz)"]
  end

  subgraph Server["SeraBot Server (single Rust binary)"]
    API["Axum API + Auth (OIDC / Sessions)"]
    GW["Tool Gateway (Allowlist, Approvals, Blocklist, Audit)"]
    RT["Turn Loop, Handoffs, Scheduler & Ops"]
    TOOLS["Docs/OCR/Images, Browser, RAG, Projects, MCP/Connectors"]
    DB[("SQLite / WAL + Envelope & Age Secrets")]
    MR["Model Router (RouterHandle, Route Chains, Failover)"]
  end

  subgraph Egress["Outbound Model Egress"]
    RELAY["Desktop Network Relay (opt-in TLS tunnel)"]
    LLM["LLM Providers (OpenAI-compat, Anthropic, Responses, Cloud Code)"]
  end

  D & M & TG & W --> API
  API --> RT
  RT --> GW --> TOOLS
  API & RT & GW & TOOLS <--> DB
  RT --> MR
  MR -->|Direct HTTPS| LLM
  MR -->|Optional per-provider CONNECT| RELAY --> LLM
```

---

## Quick start / build

### Linux (Ubuntu / WSL)

Requires Rust (`rust-version = "1.95"`, edition 2024; see [`Cargo.toml`](Cargo.toml)):

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
cargo build --release --locked
```

### Windows (MSVC)

```bat
scripts\cargo-win.bat check --workspace --all-targets
scripts\cargo-win.bat test --workspace --locked
```

### Android ([`apps/serabot_mobile`](apps/serabot_mobile))

Release APKs are built in GitHub Actions CI ([`docs/mobile-client.md`](docs/mobile-client.md)). Local Dart checks require no Android SDK:

```bash
cd apps/serabot_mobile
flutter pub get && flutter analyze && flutter test
```

---

## Configuration overview

Start from the synthetic examples in [`serabot.toml`](serabot.toml) and [`deploy/serabot.production.toml.example`](deploy/serabot.production.toml.example). Never commit real secrets, tokens, or private brand/source files.

| Section | Key verified options (defaults) | Purpose |
| --- | --- | --- |
| `[server]` | `bind` (`127.0.0.1:8787`), `allow_non_loopback` (`false`), `rate_limit_per_minute` (`60`), `event_retention_days` (`30`) | Loopback HTTP API behind TLS reverse proxy and per-user rate budgets |
| `[auth]` & `[users]` | `enabled` (`false`), `providers` (`["microsoft"]`), `tenant` (`"consumers"`), `client_id_secret`, `base_url`, `max_users` (`10`), `admin_email`, `tasks_per_user_per_day` (`500`), `child_daily_limit` (`500`) | Invitation-only Microsoft OIDC sign-in and per-member daily task/handoff caps |
| `[logging]` | `dir` (`"data/logs"`), `level` | Durable daily log files (falls back next to DB if config dir is read-only) + redacting ring buffer |
| `[llm]` / `[llm.providers.<id>]` | `kind`, `base_url`, `model`, `models`, `api_key_secret`, `data_egress_approved` (`false`), `catalog_fetch`, `plan_oauth` (`true` on `anthropic` / `openai-codex` / `github-copilot` profiles) | Provider registry, live catalog verification, egress consent, and consumer plan OAuth toggle |
| `[pdf]` | `reportlab_enabled` (`true`), `reportlab_auto_install` (`true`), `timeout_secs` (`60`), `libreoffice_preview` (`true`) | Default-enabled ReportLab rich PDF build/patch/box layout + headless LibreOffice document previews |
| `[python]` | `enabled` (`true`), `auto_install` (`true`), `allow_dynamic_packages` (`true`), `wheel_only` (`true`), `block_network` (`true`), `timeout_secs` (`90`), `max_output_bytes` (`25 MiB`), `max_output_files` (`20`) | Managed isolated Python venv (`python_run`, `python_packages`, `pypdfium2` rendering, Python custom tools) with audit-hook sandboxing |
| `[onedrive]` | `enabled` (`false`), `graph_base`, `tenant`, `client_id_secret`, `refresh_token_secret`, `folder` (`"SeraBot"`), `conflict_behavior` (`"rename"`), `redirect_base_url` | Per-user OneDrive OAuth PKCE root browsing, reads, and uploads |
| `[whatsapp_link]` | `enabled` (`true`), `dir` (`"data/whatsapp"`), `bot` (`"whatsapp"`), `max_media_bytes` (`20 MiB`), `sends_per_minute` (`6`), `sends_per_day` (`100`), `device_os` (`"Windows"`), `presence_idle_secs` (`120`) | Linked-device WhatsApp client for a spare number and allowlisted 1:1 chats |
| `[ops]` | `alerts_enabled` (`true`), `disk_alert_percent` (`90`), `memory_alert_percent` (`92`), `failover_alert_count` (`3`), `alert_cooldown_mins` (`360`), `backup_enabled` (`true`), `backup_hour_utc` (`3`), `backup_keep` (`7`), `backup_dir` (`"data/backups"`), `backup_onedrive` (`true`), `backup_onedrive_folder` (`"Backups"`), `digest_enabled`, `brief_enabled`, `triage_enabled`, `memory_review_enabled` | Member/owner operational alerts, nightly `age` DB backups + restore tests, digest, brief, triage, and memory review schedules |
| `[memory]` | `provider` (`"builtin"` \| `"mem0"`), `auto_extract` (`true`), `recall_k` (`8`), `summary_every` (`30`), `semantic_recall` (`true`), `semantic_min_similarity` (`0.82`), `conflict_check` (`true`) | Per-user memory extraction, E5 semantic recall, and contradiction checks |
| `[browser]` | `enabled` (`false`), `provider` (`"spawn"`), `max_sessions` (`2`), `idle_timeout_secs` (`600`), `auto_dismiss_banners` (`true`), `block_heavy_resources` (`false`) | Per-user headless Chromium sessions, banner dismissal, and resource blocking |
| `[vault]` | `op_path`, `pass_cli_path`, `bin_dir`, `protonpass_enabled` (`true`) | Local envelope-encrypted vault and 1Password / Proton Pass CLI pointers |
| `[approvals]` | `respect_bot_lists` (`false`) | Destructive-only approvals by default, with optional per-bot list enforcement |
| `[composio]` | `api_base`, `mcp_base`, `timeout_secs` (`30`), `max_response_bytes`, `tool_version` | Per-user Composio REST and Connect MCP (`ck_`) endpoints |

Synthetic starter files in [`config/`](config/): [`brand.example.toml`](config/brand.example.toml), [`sources.example.toml`](config/sources.example.toml), and [`suggested_prices.json`](config/suggested_prices.json).

---

## Releases & versioning

SeraBot ships as **patch batches** on top of the current minor until the owner confirms satisfaction, before advancing to the next minor. Each batch updates [`Cargo.toml`](Cargo.toml), [`apps/serabot_mobile/pubspec.yaml`](apps/serabot_mobile/pubspec.yaml), [`tasks/todo.md`](tasks/todo.md), and adds `docs/release-<version>.md`.

- **Recent highlights:** [0.75.8](docs/release-0.75.8.md) (Rune media & connection parity — native bot/group images and opt-in import of the original desktop connection) · [0.75.7](docs/release-0.75.7.md) (Rune parity & mobile security completion — Rune governance profiles + MCP integrity UI, Rune voice dictation via `rune::Recorder`, native mobile WebAuthn on Android Credential Manager + iOS ASAuthorization, Rune accessibility labels; roadmap reconciled) · [0.75.6](docs/release-0.75.6.md) (Completion & Hardening — governance-as-code TOML profiles, MCP tool-schema integrity pins, WebAuthn passkey step-up for critical approvals, Rune composer fix + parity, DeskDive diagnostics; migrations `0066`–`0068`) · [0.75.5](docs/release-0.75.5.md) (computer control through DeskDive with per-action approval, a second desktop app on Rune with its own CI, mobile catch-up, `impeccable` as the UI standard) · [0.75.4](docs/release-0.75.4.md) (The Grand Convergence — biggest patch ever: bounded routine pipelines & nightly safety evals, document collections & verifiable inline citations, unified cross-channel triage lane & idempotent delivery, budget circuit breakers & route ROI, workspace portability & storage health; migrations `0061`–`0065`) · [0.75.3](docs/release-0.75.3.md) (`ApprovalRiskTier` Critical ≤10m / Elevated ≤60m & suppressed `Always allow`, Emergency Automation Freeze `/v1/automation/{freeze,thaw}` + enriched `/v1/overview`, conditional HTTP `304` `ETag`/`Last-Modified` watcher caching & `source_stagger_secs`, dry-run Safety Eval Bench `/v1/evals`, full Mobile catch-up across Standing Grants / Prompt Library / Memory Hub & Review / Turn Safety Limits / Chat Export, migration `0060`, and [`0.75.4+` Strategic Roadmap](docs/roadmap-0.75.x.md)) · [0.75.2](docs/release-0.75.2.md) (Unified `GET /v1/overview` Command Center & live governance SSE events, Desktop Home governance cards + inline Skill Proposal Edit-before-Approve + one-click routine Reset & Resume, full Mobile ↔ Desktop parity across Today/Boundaries/Proposed Skills/Audit CSV/Tools Studio/Workflows/`strict_tools` & 14 tool packs/collapsible approval details) · [0.75.1](docs/release-0.75.1.md) (Named Action Boundary Rules + dry-run simulator, conversational `routine_*` tools in `"routines"` pack + 3-strike routine auto-pause circuit breaker, review-gated `skill_propose` Learning Queue, plain-English approval headlines, filterable Audit Trail + formula-safe CSV export, migration `0059`) · [0.75.0](docs/release-0.75.0.md) (Desktop/Mobile chat scroll stability, default ReportLab & Managed Python Workspace `python_run`/`python_packages`, Custom Tools Studio `custom.<slug>`, Custom HTTPS MCP servers, bot `strict_tools` & `packs`, custom recurring routines, opt-in desktop `rust-analyzer` LSP, migration `0058`) · [0.74.47](docs/release-0.74.47.md) (opaque elevated Chat History Card, right-edge Chat Indice Scroller + virtualized pin jump, full Server Admin Invitee/Member/Provider-Grant/Audit management) · [0.74.46](docs/release-0.74.46.md) (Claude gateway warm SDK session pool & `max_turns=1`, Anthropic prompt caching & `SYSTEM_CACHE_SPLIT`, on-demand tool packs `pack_list`/`pack_load`, background Haiku routing, Desktop Home & Quota/Cache UI polish) · [0.74.45](docs/release-0.74.45.md) (server chat workspace attachment staging, Excel/Word/PowerPoint/PDF existing-file editing, two-tier `general`/`bot` scoped self-managing memory) · [0.74.44](docs/release-0.74.44.md) (chatview compactness, AgentMail/Todoist/Tavily/Firecrawl/Exa/Resend OAuth plugins) · [0.74.43](docs/release-0.74.43.md) (FTS5 hybrid RAG, streaming deltas, Desktop/Mobile unification) · [0.74.42](docs/release-0.74.42.md) (configurable sender display name & `Reply-To`, FQDN `EHLO`/`Message-ID`/`Content-ID`, 76-char quoted-printable, RFC 2047 folding, HTML document wrapper, pre-send spam linter & SPF/DKIM/DMARC/MX deliverability check) · [0.74.41](docs/release-0.74.41.md) (`pptx_read`, PPTX table/XML/OCR indexing & vision fallback, stuck `Sending…`/scroll-lock fix, title attachment sanitizer, ElevenLabs tool guard) · [0.74.40](docs/release-0.74.40.md) (Windows drag-and-drop fix, Library Grid/List persistence & native PDF/DOCX/PPTX/XLSX previews, resilient PDF reading & mixed-PDF OCR, `pdf_read`/`split`/`stamp`/`forms`, hybrid ReportLab `pdf_build`, `office/pdf` skill) · [0.74.39](docs/release-0.74.39.md) (live view hardening + chrome strip, pin/branch messages, Send/Stop morph, Settings Save/Discard bar, `live_adaptive` kill switch) · [0.74.38](docs/release-0.74.38.md) (native-feel browser, full bot browser control, Google via connector) · [0.74.37](docs/release-0.74.37.md) (Claude plan sign-in fix, self-managed Claude gateway) · [0.74.14](docs/release-0.74.14.md) (mail window redesign, snooze/drafts/undo send/saved searches, model picker favorites + fuzzy search, Settings search, scheduled-send retries) · [0.74.10](docs/release-0.74.10.md) (chat, composer & core: scroll restore, streaming perf, Delegating card, needs_review, mobile composer catch-up, persisted drafts, compaction persistence, heartbeat, duplicate-send guard, tool digest, honest context meter) · [0.74.9](docs/release-0.74.9.md) (Library big upgrade: image cards + viewer, PDF/PowerPoint/Excel previews, Open with default app) · [0.74.8](docs/release-0.74.8.md) (Library page with tabs + upload, OneDrive mirror by default, `social_extract` images mirrored) · [0.74.7](docs/release-0.74.7.md) (tool-packs spec, skills doc polish) · [0.74.6](docs/release-0.74.6.md) (`social_extract` social media extractor, granted to all bots, `social-extract` skill) · [0.74.5](docs/release-0.74.5.md) (mail management: folders/search/flag/move/delete, signatures, desktop mail window, mobile account field) · [0.74.4](docs/release-0.74.4.md) (Hostinger IMAP fix, multi-account mail, `hostinger` & `mailbox` bots) · [0.74.3](docs/release-0.74.3.md) (LiveCard, chat stability, handwriting, mobile catch-up) · [0.74.0](docs/release-0.74.0.md) (workspace editor & gated project writes) · [0.73.0](docs/release-0.73.0.md) (project check harness, Problems panel & context meter) · [0.71.0](docs/release-0.71.0.md)–[0.72.0](docs/release-0.72.0.md) (UI/UX audit & `--fs-*` token sweep) · [0.70.0](docs/release-0.70.0.md) (JobFinder, browser upgrade, morning brief, email triage, memory review, research reports, plan/cache costs) · [0.68.0](docs/release-0.68.0.md)–[0.69.0](docs/release-0.69.0.md) (alerts, encrypted backups, image tools, budgets) · [0.66.0](docs/release-0.66.0.md)–[0.67.0](docs/release-0.67.0.md) (desktop network relay & usage insights) · [0.50.0](docs/release-0.50.0.md)–[0.65.0](docs/release-0.65.0.md) (orchestration at scale, MCP OAuth marketplace, ACP Claude Code, WhatsApp linked device, semantic memory).
- **Documentation index & deploy automation:** [`docs/README.md`](docs/README.md), [`docs/roadmap-0.75.x.md`](docs/roadmap-0.75.x.md), [`docs/deployment.md`](docs/deployment.md), [`docs/deploy-automation.md`](docs/deploy-automation.md), [`tasks/plan.md`](tasks/plan.md).

---

## Repository layout

| Path | Contents |
| --- | --- |
| [`crates/serabot`](crates/serabot) | Core Rust server, SQLite migrations (`migrations/0001..0060`), runtime, gateway, boundaries, `GET /v1/overview`, `POST /v1/automation/{freeze,thaw}`, `POST /v1/evals/run`, conditional `304` watcher caching, tools, Python workspace runner, Custom Tools Studio, connectors, and API routes |
| [`crates/serabot-desktop`](crates/serabot-desktop) | Windows Dioxus Desktop client, stylesheets (`assets/system.css`, `runs.css`, etc.), Today Command Center, Governance/Custom Tools Studio, LSP, ACP & network relay clients |
| [`crates/serabot-desktop-rune`](crates/serabot-desktop-rune) | The desktop on Rune: own workspace and lockfile, shared logic kept equal by `scripts/check-desktop-sync.py` |
| [`apps/serabot_mobile`](apps/serabot_mobile) | Flutter Android console in lockstep server parity with Desktop |
| [`services/python_workspace`](services/python_workspace) | Pinned Office/PDF/chart requirements, `sys.addaudithook`-hardened script runner, `pypdfium2` page renderer, and pytest suite |
| [`bots/`](bots/) & [`prompts/`](prompts/) | Seed templates for the 22 shipped bots (with compiled-in fallback in `shipped.rs`) |
| [`skills/`](skills/) | 41 shipped domain & workflow skill packs |
| [`plugins/`](plugins/) | Marketplace plugin manifests (14 real OAuth hosts + blocked `*.example.invalid` placeholders) |
| [`config/`](config/) & [`deploy/`](deploy/) | Synthetic config examples, suggested price table, systemd units, and OIDC deploy broker/scripts |
| [`scripts/`](scripts/) | Build, WSL gate, Windows cargo wrapper, backup, and load-fixture helpers |
| [`docs/`](docs/) & [`tasks/`](tasks/) | Specs, release notes, API/connector/vault guides, and reconstruction plans |
| [`AGENTS.md`](AGENTS.md) | Product boundary, security invariants, and contributor/agent rules |

---

## What SeraBot is not

Per the product boundary in [`AGENTS.md`](AGENTS.md), SeraBot intentionally excludes:

- **Open self-signup:** Invitation-only small circle (≤ ~10 users).
- **Multi-service infrastructure:** No Docker, PostgreSQL, or separate microservices—one Rust binary and one SQLite/WAL database.
- **A local chat LLM:** Model inference calls external configured providers (embeddings run locally for RAG/memory).
- **A general Node.js or `stdio` plugin runtime:** Local `stdio` MCP plugins are refused on the server; the only Node.js exception is the desktop-only, folder-fenced `@agentclientprotocol/claude-agent-acp` adapter using the member's own Node.js.
- **Free-form agent-to-agent chatter:** Orchestration and teammate calls are bounded and deterministic.
- **A full web app:** Browser-served pages are limited to landing, login, health, and client downloads; full interaction lives in the desktop, mobile, Telegram, and WhatsApp clients.

---

## Verification & data hygiene

Automated test suites run against synthetic fixtures, wiremock servers, and in-memory SQLite stores. Live third-party integrations (AI providers, MCP OAuth hosts, OneDrive, WhatsApp linked device, live websites, ACP Claude Code, Windows WebView2 renders) are only considered verified once exercised against the owner's real accounts and hardware. Never commit real credentials, private documents, blocklists, or databases.

## License

Licensed under the [MIT License](LICENSE).
