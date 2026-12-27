# The Rune desktop (`crates/serabot-desktop-rune`)

Status: owner decision, 0.75.5. A second copy of the desktop app with its interface
rewritten on [Rune](https://github.com/anomalyco/rune) (native GPU UI, no WebView2). Both
apps are maintained until the owner picks one. Neither depends on the other, so either can
be deleted by removing its folder and its workflow.

## Rules

- **Copy, not share.** The UI-free logic (`api`, `session`, `state`, `worker`, …) is a copy
  of `crates/serabot-desktop/src`. A logic change lands in both crates in the same commit;
  `scripts/check-desktop-sync.py` lists files that differ and fails on an undeclared one.
- **Own workspace.** The crate has its own `[workspace]` and `Cargo.lock` and is excluded
  from the root workspace: Rune is pre-release and must not be able to break the server or
  the shipping desktop. CI is `.github/workflows/desktop-rune.yml`.
- **Pinned Rune.** One git `rev` of Rune's `dev` branch for every `rune*` dependency.
- **Own identity.** Credential service, data folder, updater asset and window title carry
  `Rune`, so both apps can be installed and signed in side by side. Since 0.75.8 the
  Windows sign-in screen offers an explicit **Import from SeraBot Desktop** action for
  the original saved origin and Credential Manager login; it copies them into Rune's own
  identity rather than silently sharing credentials.
- **Same limits.** Talks to the API only. No new capability that the Dioxus app lacks.

## Structure

- `src/lib.rs` — the copied logic, crate name `serabot_desktop`.
- `src/main.rs` — `AppSpec`, scenes for headless snapshots.
- `src/app/mod.rs` — `App { session, ui }`, the poll that calls `Session::tick`.
- `src/app/theme.rs` — the `Kit` (light and dark) from the tokens in `DESIGN.md`.
- `src/app/widgets.rs` — page header, card, stat, empty, error, skeleton, row.
- `src/app/shell.rs` — rail, sidebar, topbar, banners, toasts, overlays.
- `src/app/pages/*.rs` — one file per page; each owns its `PageState`.

Handlers call `Session` methods; views only read. No network or disk work on the UI thread.

## Checking a screen

```bash
cargo run -- --list-scenes
cargo run -- --scene chat --snap chat.png --settle --size 1280x820
cargo run -- --scene chat --tree chat.json --settle
```

Every page has a scene with synthetic data, and a test that renders it at 920x620 and
1280x820 without overflow.
