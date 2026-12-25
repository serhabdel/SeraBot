# SeraBot `0.75.6` — Concrete Release Plan

> **Status:** Proposed — awaiting owner approval before implementation.
> **Theme:** "Completion & Hardening" — close known gaps from 0.75.4/0.75.5, then add security hardening from the 0.76.0 candidate list.
> **Parity invariant:** Every server-backed feature ships Desktop ↔ Mobile lockstep. Rune desktop shared-logic changes go through `scripts/check-desktop-sync.py`.

---

## Where we are

| Release | Theme | Status |
| --- | --- | --- |
| 0.75.4 | The Grand Convergence (5 pillars) | Merged via PR #194 |
| 0.75.5 | DeskDive computer control + Rune desktop | Released (`v0.75.5` tag) |
| **0.75.6** | **Completion & Hardening** | **This plan** |

---

## Pillar 1 — Close 0.75.4 Integration Gaps (quick wins, ~2-3 days)

Four known gaps deferred from the Grand Convergence. All are wiring/completion work, no new design needed.

| # | Gap | Fix | Files |
| --- | --- | --- | --- |
| 1.1 | WhatsApp/Telegram send-path idempotency not wired (ledger ready, only `mail_send` connected) | Wire `whatsapp_link_send` and `telegram_send_document` into the delivery ledger — check before send, record after, skip on duplicate key | `crates/serabot/src/whatsapp_link/client.rs`, `crates/serabot/src/maker.rs`, `crates/serabot/src/triage.rs` |
| 1.2 | Desktop `PipelineCard` not wired into `WorkflowsView` render tree | Add state signals + section placement in `WorkflowsView` | `crates/serabot-desktop/src/ui_workflows.rs`, `workflows.rs` |
| 1.3 | Desktop Settings export/import drawer missing (mobile has full section) | Add Workspace Export/Import drawer in Desktop Settings → Advanced | `crates/serabot-desktop/src/ui/settings_view.rs`, `api.rs` |
| 1.4 | `GET /v1/collections/{id}/bots/{bot_name}` ignores `{id}` path param | Either honor the `{id}` filter or fix the route shape to `GET /v1/bots/{bot_name}/collections` | `crates/serabot/src/api/collections.rs` |

---

## Pillar 2 — Rune Desktop Parity Catch-Up (~3-5 days)

0.75.5 shipped the Rune desktop with accepted known gaps. Close the most impactful ones.

| # | Gap | Fix | Files |
| --- | --- | --- | --- |
| 2.1 | Usage page barely started (`usage.rs` + `usage/remote.rs` only) | Complete the usage page: cost leaderboard, cache-hit rates, budget policy switch (matches Dioxus `ui_usage_insights.rs`) | `crates/serabot-desktop-rune/src/usage/` |
| 2.2 | No computer-control screen (shared `computer/` logic synced but unwired) | Wire the DeskDive install + session start/stop UI into the Rune settings page | `crates/serabot-desktop-rune/src/` (new `computer_view.rs`) |
| 2.3 | Bots management `view` unwired (no `Section::Bots` page) | Add the bots management page matching Dioxus `ui_bots.rs` | `crates/serabot-desktop-rune/src/` |
| 2.4 | No voice recording (needed WebView2) | Evaluate: either implement with Rune-native audio capture or document as permanent limitation | Decision needed |

> **Note:** Pillar 2 changes to shared logic must land in both desktops via `scripts/check-desktop-sync.py --copy`.

---

## Pillar 3 — Governance-as-Code Sync (~5-7 days)

Pulled forward from the 0.76.0 candidate list. Builds directly on 0.75.4 Pillar 5's workspace export infrastructure.

**Goal:** Bidirectional export/import of a single TOML governance profile (action boundaries + safety evals + bot `strict_tools`/`packs` + turn limits) for repeatable team templates across invited members.

### Server (`crates/serabot`)
- **Migration `0066_governance_profiles.sql`:** `governance_profiles` table (id, user_id, name, description, profile_toml, created_at, updated_at)
- **`governance_profile.rs`:** Serialize/deserialize a `GovernanceProfile` struct to/from TOML. Profile contains: boundary rules, safety eval cases, bot tool configs (`strict_tools`, `packs`, `require_approval`), turn limits
- **`store_governance_profile.rs`:** UID-scoped CRUD for profiles
- **`api/governance.rs`:**
  - `GET /v1/governance/profiles` — list saved profiles
  - `POST /v1/governance/profiles` — create from current state or TOML body
  - `GET /v1/governance/profiles/{id}/export` — download as `.toml` file
  - `POST /v1/governance/profiles/{id}/apply` — apply profile to current workspace (with dry-run preview)
  - `POST /v1/governance/import` — import a `.toml` file as a new profile
- **Audit:** All profile operations recorded via `record_audit`

### Desktop & Mobile
- Governance profile list + editor in **Settings → Safety** (Desktop) / **BoundariesScreen** (Mobile)
- "Export current governance as TOML" action
- "Apply profile" with dry-run diff preview (what would change)
- Profile templates gallery (owner-curated starting points)

---

## Pillar 4 — MCP Catalog & Tool-Schema Integrity (~5-7 days)

Pulled forward from the 0.76.0 candidate list. Supply-chain security for remote MCP plugins.

**Goal:** Detect when a remote HTTPS MCP server quietly changes its tool schemas between calls.

### Server (`crates/serabot`)
- **Migration `0067_mcp_integrity.sql`:** `mcp_tool_schema_pins` table (id, user_id, server_url, tool_name, schema_sha256, pinned_at, last_seen_at, last_schema_sha256)
- **`mcp_integrity.rs`:**
  - On every MCP `tools/list` response, compute SHA-256 of each tool's schema
  - Compare against stored pin; on mismatch, record the diff and raise an `ops` alert (`mcp_schema_changed`)
  - `GET /v1/marketplace/integrity` — list all pins with current vs pinned schema hash
  - `POST /v1/marketplace/integrity/{id}/accept` — accept a schema change (re-pin)
  - `POST /v1/marketplace/integrity/{id}/block` — block the tool until reviewed
- **Gateway integration:** Tools with unaccepted schema changes require approval before first use after the change
- **Ed25519 manifest signatures (optional, owner-gated):** Verify plugin manifest signatures against a pinned owner public key. Off by default; `[marketplace] require_signatures = true` enables.

### Desktop & Mobile
- Integrity status badge on each MCP plugin card (pinned / changed / blocked)
- Schema diff viewer (old vs new tool schema side-by-side)
- "Accept change" / "Block tool" actions with audit trail

---

## Pillar 5 — WebAuthn Step-Up for Critical Approvals (~5-7 days)

Pulled forward from the 0.76.0 candidate list. Hardware-backed confirmation for the most dangerous actions.

**Goal:** Require WebAuthn/biometric confirmation before approving `ApprovalRiskTier::Critical` actions, preserving single-tap for non-critical.

### Server (`crates/serabot`)
- **Migration `0068_webauthn.sql`:** `webauthn_credentials` table (id, user_id, credential_id, public_key, counter, name, created_at, last_used_at)
- **`webauthn.rs`:**
  - `POST /v1/webauthn/register/options` — begin passkey registration (challenge)
  - `POST /v1/webauthn/register/verify` — complete registration
  - `POST /v1/webauthn/assert/options` — begin assertion (for approval step-up)
  - `POST /v1/webauthn/assert/verify` — verify assertion
  - `GET /v1/webauthn/credentials` — list registered passkeys
  - `DELETE /v1/webauthn/credentials/{id}` — remove a passkey
- **Gateway integration:** When `ApprovalRiskTier::Critical` and the user has ≥1 passkey registered, the approval card requires a WebAuthn assertion before the approval is accepted. Users without passkeys keep the existing single-tap flow.
- **Origin binding:** RP ID tied to the server's configured origin; `localhost` allowed for desktop loopback

### Desktop & Mobile
- Passkey management in **Settings → Security** (register, name, remove)
- Critical approval cards show a "Confirm with passkey" button when passkeys are registered
- Mobile uses platform biometrics (fingerprint/face) via `local_auth` package
- Desktop uses Windows Hello via WebView2 WebAuthn API

---

## What This Defers

| Item | Reason | Target |
| --- | --- | --- |
| Continuous Synthetic Soak & Chaos Suite | Large testing infrastructure project, needs dedicated design | 0.75.7+ |
| Rune voice recording | May need WebView2; evaluate feasibility first | Decision needed |
| Ed25519 manifest signatures (mandatory mode) | Optional in Pillar 4; mandatory enforcement needs owner key management design | 0.76.0 |
| Full 0.76.0 minor bump | Owner hasn't declared satisfaction with 0.75.x yet | When owner says so |

---

## Release Mechanics

| Item | Detail |
| --- | --- |
| **Version** | `Cargo.toml`/`Cargo.lock` → `0.75.6`; `pubspec.yaml` → `0.75.6+127`; Rune crate version follows |
| **New migrations** | `0066_governance_profiles.sql`, `0067_mcp_integrity.sql`, `0068_webauthn.sql` |
| **New docs** | `docs/release-0.75.6.md`; update `docs/roadmap-0.75.x.md`, `README.md`, `AGENTS.md`, `tasks/todo.md` |
| **Verification** | Full gate: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked`, `flutter analyze`, `flutter test`, `scripts/check-desktop-sync.py` |
| **Estimated scope** | ~5-7k lines Rust + ~2-3k lines Dart + ~2-3k lines Rune/Desktop UI |

---

## Suggested Phasing

Given 5 pillars, recommend **two sub-batches**:

| Batch | Pillars | Theme | Est. effort |
| --- | --- | --- | --- |
| **0.75.6** | P1 + P2 + P3 | Completion (close gaps) + Governance-as-Code | ~2 weeks |
| **0.75.7** | P4 + P5 | Hardening (MCP integrity + WebAuthn) | ~2 weeks |

Or ship all 5 as a single 0.75.6 if you want another "biggest ever" — your call.

---

## Owner Decisions Needed

1. **Phasing:** Two sub-batches (0.75.6 + 0.75.7) or all-in-one 0.75.6?
2. **Pillar 2.4 (Rune voice):** Implement with Rune-native audio, or document as permanent limitation?
3. **Pillar 5 (WebAuthn):** Include in 0.75.6, or defer to 0.75.7/0.76.0? (It's the most complex pillar — new crypto, new UX, platform-specific biometric APIs)
4. **Pillar 4 (Ed25519):** Ship optional signature verification now, or defer the signature piece and only do schema-pin diffing?
