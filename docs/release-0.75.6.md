# SeraBot 0.75.6 — Completion & Hardening

Patch release on the 0.75.x line. Closes the integration gaps left by 0.75.4,
fixes the Rune desktop composer and DeskDive diagnostics, and ships three new
governance pillars: Governance-as-Code, MCP Tool-Schema Integrity, and WebAuthn
step-up for critical approvals.

## P1 — Close 0.75.4 gaps

- **Send-path idempotency** — `whatsapp_link_send` and `telegram_send_document`
  now check the delivery ledger before sending and record after, same pattern
  as `mail_send` (0.75.4). Repeat calls skip with `already_sent`.
- **PipelineCard wired into WorkflowsView** — the Routine Pipelines section is
  now live in the Desktop Workflows tab (was a standalone component in 0.75.4).
- **Workspace export/import in Desktop Settings** — `WorkspacePortabilityCard`
  in Settings → About with Export (save dialog) and Import (skip/rename/overwrite).
- **Collections bots endpoint fix** — `GET /v1/collections/{id}/bots/{bot_name}`
  ignored `{id}`; replaced with `GET /v1/bots/{bot_name}/collections`. Both
  Desktop and Mobile clients updated.

## P2 — Rune desktop parity & composer fix

- **Composer bug fixed** — the `on_edit` lens had a re-sync side effect that
  wiped each just-typed character before `on_change` could store it. The lens
  is now a pure accessor; session→editor sync runs from the frame poll. Same
  bug in the group rules editor, fixed identically. Two repro tests prove
  typing reaches `session.composer`.
- **Usage page** — channels card, cost & cache-hit leaderboard, budget policy
  card (mode switch, monthly budget, fallback route), mirroring Dioxus.
- **Computer control** — status card + Start dialog wired into Settings →
  Computer control, mirroring `ui_computer.rs`.
- **Bots management** — sidebar robot button opens the bots pane.
- **Voice recording** — documented as a known limitation (pinned Rune rev has
  no audio capture; Dioxus uses WebView2 MediaRecorder).

## DeskDive diagnostics

- Child-spawn errors now name the failure class instead of silently discarding
  the OS error. `PermissionDenied` explicitly calls out Windows Security/
  Defender — the most likely real-world cause of "Start does nothing" with the
  unsigned DeskDive binary.
- `pack_list` description now names the `computer` pack (was missing), and
  `auto_preload_packs` gained keywords (`my desktop`, `see my screen`, etc.)
  so natural phrasings pre-load the pack.

## P3 — Governance-as-Code (migration 0066)

- TOML governance profiles: boundaries + evals + bot `strict_tools`/`packs`/
  `require_approval` + turn limits, exportable and applicable across members.
- `governance_profile.rs` — `export_current`, `to_toml`/`from_toml` (1 MiB
  bound, schema version check), `apply_profile` with dry-run diff. Bot configs
  only touch `strict_tools`/`packs`/`require_approval` — a profile cannot
  grant new permissions.
- 9 routes: `GET/POST /v1/governance/profiles`, `GET/PUT/DELETE
  /v1/governance/profiles/{id}`, `GET .../export`, `POST .../apply?dry_run=true`,
  `POST /v1/governance/export-current`, `POST /v1/governance/import`.
- Desktop: `GovernanceProfilesCard` in Settings → Safety. Mobile: card in
  Boundaries screen.

## P4 — MCP Tool-Schema Integrity (migration 0067)

- SHA-256 tool-schema pins: the server hashes every tool schema on each
  `tools/list` and compares against the pin. New tools auto-pin; changed tools
  are flagged; removed tools are marked.
- Gateway enforcement: `blocked` tools are denied outright (audited
  `mcp_integrity.blocked_denied`); `changed` tools force the approval path
  before first use after the change.
- 5 routes: `GET /v1/marketplace/integrity`, `GET .../changes`,
  `POST .../{id}/accept|block|unblock`.
- Mobile: 4th "Integrity" tab in Tools Studio with pin cards, schema diff
  bottom sheet, accept/block/unblock actions. Desktop: badges + diff viewer
  in the Marketplace screen.

## P5 — WebAuthn Step-Up (migration 0068)

- Passkey confirmation for `ApprovalRiskTier::Critical` approvals. Members
  with a registered passkey must confirm critical approvals with a WebAuthn
  assertion instead of a single tap.
- `webauthn.rs` — WebAuthn L2 relying-party ceremonies on `p256` (ES256) +
  `rsa` (RS256) with a hand-rolled CBOR decoder. Registration + assertion
  options, attestation parsing (`none`/`packed`), signature verification over
  `authData ‖ SHA256(clientDataJSON)`, rpIdHash/origin/challenge/UP+UV flag
  checks, signature-counter anti-replay.
- Config: `[webauthn]` section (`enabled`, `rp_id`, `rp_name`, `origin`,
  `challenge_ttl_minutes` ≤5).
- Desktop: "Confirm with passkey" button on critical approval cards (WebView2
  `navigator.credentials.get`). Mobile: biometric-gated button + Passkeys
  screen (native Credential Manager / ASAuthorization is a follow-up).

## Known limitations

- **Mobile WebAuthn** — the cryptographic ceremony uses a `serabot/webauthn`
  MethodChannel seam; the native Android Credential Manager / iOS
  ASAuthorization implementation is a follow-up. Until then, mobile confirm
  raises `MissingPluginException` (surfaced as a message).
- **Rune voice recording** — the pinned Rune rev has no audio capture;
  documented as a permanent limitation unless the Rune rev is bumped.
- **Rune governance/integrity UI** — shared API client logic is synced; the
  Rune-native UI screens for governance profiles and MCP integrity are
  follow-ups.
- **DeskDive live verification** — requires a real Windows PC with the
  owner-approved DeskDive install. The new error messages name the failure
  class if Start fails.

## Verification

- `cargo fmt --all -- --check` — clean
- `cargo clippy --workspace --all-targets -- -D warnings` — clean
- `cargo test --workspace --locked` — exit 0
- Rune crate: `cargo check/clippy/test --locked` — 988 tests pass
- Mobile: `flutter analyze` — no issues; `flutter test` — 369 tests pass
- Desktop sync: 89 shared files match
