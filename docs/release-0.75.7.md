# SeraBot 0.75.7 — Rune parity & mobile security completion

Patch release on the 0.75.x line. Formalizes PR #197 (Rune governance profiles
and MCP integrity UI) and closes the two weakest gaps left by 0.75.6: Rune voice
dictation and the non-functional mobile WebAuthn step-up.

## P1 — Rune governance & integrity UI (PR #197)

- **Governance Profiles card** in Rune Settings → Safety: list saved profiles
  with Export / Preview / Apply / Delete, export current governance state as
  TOML, create a profile from current state, import TOML, and a dry-run diff
  preview before applying.
- **MCP Integrity section** in Rune Marketplace: tool-schema pin list with
  status chips (Pinned / Changed / Blocked / Removed), a diff view of pinned vs
  last-seen schema JSON, and Accept change / Block tool / Unblock actions.

## P2 — Rune voice dictation

- The 0.75.6 note "the pinned Rune rev has no audio capture" was wrong: the
  pinned rev re-exports `rune::Recorder` (WASAPI + Media Foundation on Windows)
  behind the default `media` feature. No new dependency.
- Mic button in the Rune composer with record / stop / cancel, an elapsed
  timer, and accessible labels. Recording is captured in memory as WAV
  (`note.wav`, a server-allowed extension) and fed to the already-ported
  `POST /v1/audio/transcribe` pipeline; the transcript lands in the composer
  as a **draft, never auto-sent**, with a "Transcribing voice note…" indicator
  and a retry banner on failure. Leaving the chat page cancels a live capture.

## P3 — Native mobile WebAuthn (Android + iOS)

- **Android**: new `WebAuthnChannel.kt` implements `createCredential` and
  `getAssertion` over the `serabot/webauthn` MethodChannel using AndroidX
  Credential Manager passkeys (androidx.credentials 1.5.0 suspend APIs),
  registered from `MainActivity`, with single-flight ceremonies and
  `bad_args` / `canceled` / `ceremony_failed` / `busy` error codes.
- **iOS**: `serabot/webauthn` channel in `AppDelegate.swift` using
  ASAuthorizationPlatformPublicKeyCredentialProvider (iOS 16+ availability
  guards) plus `NSFaceIDUsageDescription` in Info.plist. iOS has no
  `excludeCredentials` equivalent, so the list is validated but ignored; the
  server's `UNIQUE(user_id, credential_id)` still rejects duplicate
  registration, so this does not weaken the ceremony.
- **Dart fix**: the channel now receives the inner ceremony options instead of
  the server's double-wrapped `{"options": ...}` envelope.

## P4 — Rune accessibility pass

- All 43 `IconButton` call sites in the Rune app now carry an explicit
  accessible label (previously some relied on tooltip fallback); the new voice
  controls add timer/status roles and polite live regions. These semantics feed
  the platform a11y bridges (Windows UIA and friends).

## Docs

- `docs/roadmap-0.75.x.md` reconciled to shipped reality: the old 0.75.7/0.75.8
  sections described work that had already landed in 0.75.4; remaining
  candidates moved to 0.75.8 and 0.76.0.

## Known limitations / unverified

- **iOS WebAuthn is not compiled or device-tested** (requires macOS/Xcode), and
  real ceremonies need the owner's `webcredentials` associated-domain
  entitlement plus the corresponding AASA file.
- **Origin alignment**: the server checks `clientDataJSON.origin` against
  `[webauthn] origin` (default `http://{rp_id}:{port}`). Native OS passkey
  providers may emit a different origin, so a real device ceremony may require
  setting `[webauthn] rp_id` / `origin` to match. Not device-verified.
- **Android WebAuthn compiled but not run** against a real passkey provider;
  **Rune dictation was tested headless** (Rune's `FakeMicrophone`), not against
  a real microphone and server transcription.
- Re-registering the *same* passkey is rejected by the server's uniqueness
  constraint with a raw error; a friendlier duplicate message is a follow-up.

## Verification

- Rune crate: `cargo fmt --check`, `cargo check`, `cargo clippy --locked
  --all-targets -- -D warnings` clean; `cargo test --locked` — 1156 tests pass
  (including 6 new dictation tests).
- Mobile: `flutter analyze` clean; `flutter test` — 369 tests pass; Android
  `:app:compileDebugKotlin` succeeds (Gradle).
- Workspace: `scripts\cargo-win.bat check --workspace --all-targets` and
  `scripts\cargo-win.bat test --workspace --locked` pass (3539 tests).
