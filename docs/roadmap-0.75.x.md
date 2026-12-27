# SeraBot `0.75.x` → `0.76.0` Strategic Roadmap

> **Status:** Reconciled during 0.75.8. The milestone plan below now reflects
> what actually shipped; earlier drafts planned 0.75.7/0.75.8 content that had
> already landed in 0.75.4. Per the release rules in [`AGENTS.md`](../AGENTS.md),
> SeraBot advances in **patch batches** on top of `0.75` (`0.75.4`, `0.75.5`, …)
> until the owner explicitly signs off before moving to `0.76.0`. Every
> server-backed release ships in **Desktop (`crates/serabot-desktop`) ↔ Mobile
> (`apps/serabot_mobile`) lockstep parity**, excluding strictly PC-local bridges
> (`ACP Claude Code`, `Desktop Network Relay`, `Local Folders`, local
> `rust-analyzer` LSP).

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

### `v0.75.4` — The Grand Convergence (shipped)

Five migrations (0061–0065), five pillars, Desktop ↔ Mobile lockstep parity:

- **Bounded routine pipelines** (`routine_pipelines.rs`, migration 0061) with
  nightly safety eval sweeps and the 3-strike routine circuit breaker.
- **Document collections with verifiable inline citations**
  (`doc_collections.rs`, migration 0062) plus `extract_structured`.
- **Unified cross-channel triage lane** with idempotent delivery
  (`triage.rs`, migration 0063).
- **Budget circuit breakers with route ROI** (`budget_policy.rs`, migration
  0064) — the 80/100% alerts from 0.69 plus opt-in routine downgrade/pause.
- **Workspace portability with storage health** (`workspace_bundle.rs`,
  migration 0065) and the mobile offline cache (`offline_cache.dart`).

### `v0.75.5` — DeskDive computer control & the Rune desktop (shipped)

- PC-started view/control sessions (5/15/30 minutes, never renewed), pinned
  DeskDive 0.4.2 install checked by size + SHA-256, frames in memory only and
  untrusted, `pc_act` at the critical tier with an approval every time, remote
  stop only (`docs/specs/deskdive-computer-control.md`).
- Second desktop app `crates/serabot-desktop-rune` — the Rune rewrite of the
  console, own workspace and lockfile, kept in sync with
  `scripts/check-desktop-sync.py` (`docs/specs/desktop-rune.md`).

### `v0.75.6` — Completion & Hardening (shipped)

- Send-path idempotency for WhatsApp/Telegram; PipelineCard wired into
  WorkflowsView; Workspace export/import in Desktop Settings; collections bots
  endpoint fix.
- Rune composer typing bug fix, usage page, computer control, bots management;
  DeskDive diagnostics naming the failure class.
- **Governance-as-Code** (migration 0066): TOML governance profiles with
  dry-run apply; a profile cannot grant new permissions.
- **MCP Tool-Schema Integrity** (migration 0067): SHA-256 pins on every
  `tools/list`; changed tools force re-approval, blocked tools are denied.
- **WebAuthn step-up for Critical approvals** (migration 0068): ES256 + RS256
  with a hand-rolled CBOR decoder; Desktop confirm via WebView2. The native
  mobile provider was a follow-up — it lands in 0.75.7.

### `v0.75.7` — Rune parity & mobile security completion (shipped)

- Rune governance profiles card (Settings → Safety) and MCP integrity section
  (Marketplace), completing PR #197.
- **Rune voice dictation**: `rune::Recorder` (WASAPI/Media Foundation at the
  pinned rev, no new dependency) feeding the already-ported
  `/v1/audio/transcribe` pipeline into the composer draft, with timer, cancel,
  transcribing indicator and retry.
- **Rune accessibility pass** on the new and changed surfaces, using the
  existing `El`/rune-kit semantics hooks (`role`, `label`, `live_region`).
- **Native mobile WebAuthn**: Android Credential Manager
  (`WebAuthnChannel.kt`) and iOS ASAuthorization replace the
  `MissingPluginException` stub; the Dart side now unwraps the server's
  `{"options": ...}` envelope before invoking the channel.

### `v0.75.8` — Rune media & connection parity (shipped)

- **Native Rune avatars and pictures**: fetched bot/group PNGs render through
  Rune's native image cache in the sidebar, chat header/messages/cards, group
  members, workflows, and picture dialogs. Bundled defaults and letter
  fallbacks remain supported; cache keys are scoped by server and signed-in user.
- **Opt-in connection import**: the Windows sign-in screen can import the
  original desktop's validated server origin and existing Credential Manager
  login into Rune's separate `SeraBotRune` identity. Tokens never enter
  settings files or logs; expired, unsafe, and invalid saved connections are
  refused.

### `v0.75.9` — Remaining candidates (not committed)

- **Tool-pack footprint advisor** (`GET /v1/analytics/tool-footprint`):
  token overhead of preloaded packs per bot; flag unused tools eligible for
  `strict_tools` pruning.
- **Safety eval route canary**: run the synthetic boundary/schema/prompt
  checks against a newly configured provider route before promoting it.
- **Artifact lineage & diff strip**: parent artifact hash + producing
  `routine_run_id`/`turn_id`, `GET /v1/artifacts/{hash}/diff` for
  markdown/text/JSON deliverables.
- **Continuous synthetic soak & chaos suite**: DB lock contention, SSE
  disconnect/resume cursors, conditional 304 watcher storms, freeze/thaw
  races under synthetic load.

### `v0.76.0` — Candidate next minor (Requires Explicit Owner Approval)

> Only after the owner confirms satisfaction with the `0.75.x` series.

- **Signed / checksummed catalog manifests**: optional Ed25519 manifest
  signatures for remote HTTPS MCP definition updates. The per-`tools/list`
  SHA-256 tool-schema pins already ship since 0.75.6.
- **Memory architecture v2**: per-bot private memory scope and the
  contradiction check for facts added from the console (deferred since 0.62).
- Governance-as-Code sync and WebAuthn step-up shipped in 0.75.6/0.75.7 and
  are no longer candidates.

---

## Per-Release Mobile ↔ Desktop Parity Checklist

Every `0.75.x` batch is considered incomplete until all boxes below are checked:

- [ ] **API & Event Contract:** All new `/v1/*` routes and SSE events documented cleanly and UID-scoped at the store boundary.
- [ ] **Desktop (`crates/serabot-desktop`):** Implemented, styled in shared CSS tokens (`system.css` / `--fs-*`), and verified with `cargo clippy -p serabot-desktop --features ui-check -- -D warnings`.
- [ ] **Mobile (`apps/serabot_mobile`):** Models (`models.dart` / `governance_models.dart`), `ApiClient` methods, screens, `QuickJumpSheet` entries (checked against `'action'` filter collision), and `flutter test` synthetic widget tests added alongside Desktop.
- [ ] **Security & Docs:** `AGENTS.md`, `README.md`, `tasks/todo.md`, and `docs/release-<version>.md` updated in the same release commit; live integrations marked unverified until tested against owner accounts.
