# SeraBot 0.75.8 — Rune media & connection parity

Patch release on the 0.75.x line. Closes the two largest Rune gaps against the
Dioxus desktop: bot/group avatars and pictures were fetched but never drawn,
and Rune had no way to reuse the original desktop's saved connection.

## P1 — Native avatar & picture rendering in Rune

- The fetch pipeline already stored avatar PNGs in `state.avatars`; Rune views
  only drew letter fallbacks. New `crates/serabot-desktop-rune/src/app/avatars.rs`
  decodes the data URLs into a cached `Image` per key, draws them with
  `SurfaceFit::Fill` clipped to the tile radius, and keeps the letter fallback
  while loading, missing, or invalid. Test selectors `avatar-image` /
  `avatar-letter` distinguish the two states.
- Wired into the chat header, empty chat, message rows, cards and group
  members; the bot sidebar, bot settings picture row and new-bot/new-group
  picture dialogs; and workflow plans, routines and sources.
- Cache keys are scoped by server origin plus signed-in user ID (with an
  `epoch` fallback before `/v1/me` resolves), so one user's images are never
  reused for another user or server.
- Shared borrowed lookup `avatars::image_data_url` added to both desktop
  copies: prefers fetched image bytes, falls back to bundled defaults.

## P2 — Import from SeraBot Desktop (Windows)

- New ghost button on the Rune connect page, shown while sign-in is idle. It
  reads the original desktop's settings (`%APPDATA%\SeraBot`) and its Windows
  Credential Manager entry (service `SeraBot`, account `owner-api-token`),
  then imports server, token and expiry into Rune's **separate** identity
  (service `SeraBotRune`, `%APPDATA%\SeraBotRune`). Side-by-side independent
  sign-ins remain supported; nothing is shared or migrated destructively.
- Least privilege: the saved origin and expiry are validated **before** the
  credential store is read, so an invalid or expired connection never touches
  the saved token. Embedded-credential URLs, expired logins and malformed
  tokens are refused with plain-English errors.
- No disk or Credential Manager access on the UI thread: the read runs on a
  `serabot-import` worker thread and the result is applied on the UI thread
  through `Session::import_connection`, which validates again and persists
  through the normal `PersistTask::Credentials` path (token stays in
  `SecretString`, old token zeroized). The button shows `Importing…` and is
  disabled while the worker runs.
- Shared `Session::import_connection` added to both desktop copies so the
  behavior stays in sync.

## Docs

- `docs/specs/desktop-rune.md` documents the explicit import while retaining
  the separate identity; `docs/roadmap-0.75.x.md` marks 0.75.7 shipped and
  moves remaining candidates to 0.75.9; `README.md`, `tasks/todo.md` and
  `AGENTS.md` updated. Versions bumped to 0.75.8 (`Cargo.toml`, Rune
  `Cargo.toml`, mobile `pubspec.yaml` 0.75.8+130).

## Known limitations / unverified

- **Import is Windows-only** and requires an existing original-desktop saved
  connection. The real Windows Credential Manager read was **not exercised**;
  tests use synthetic fixtures and a fake persistence worker.
- **Avatar rendering was tested headlessly** with synthetic PNGs (including a
  render test asserting an actual `avatar-image` element); a real
  Windows/server visual pass remains an owner check.
- No live provider or account verification was performed.

## Verification

- Rune crate: `cargo fmt --all -- --check`, `cargo clippy --locked
  --all-targets -- -D warnings` clean; `cargo test --locked` — 934 library +
  56 HTTP integration tests pass (exit 0), including the new avatar cache,
  cache-scoping, render and import-validation tests.
- Workspace: `scripts\cargo-win.bat check --workspace --all-targets` passes;
  `scripts\cargo-win.bat test --workspace --locked` exits 0 — 2530 serabot
  lib (7 ignored) + 950 serabot-desktop lib + 5 + 56 integration tests pass,
  zero failures.
- `python scripts/check-desktop-sync.py` — 89 shared files match;
  `git diff --check` clean.
