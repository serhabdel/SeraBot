# 0.75.5 — work in progress and how to resume

Snapshot of 2026-12-23, branch `feat/v0.75.5`. **Do not merge this state.** The code was
committed to save it: several parts were stopped mid-edit and nothing has passed the full
gate. The version is still `0.75.4` in the main workspace and the mobile app (only the Rune crate says `0.75.5`).
Delete this file when the release is ready.

## Goal

1. Integrate [DeskDive](https://github.com/lymvista/DeskDive) into the desktop app.
2. Keep improving the current desktop app, and bring mobile level.
3. Rewrite the desktop on [Rune](https://github.com/anomalyco/rune) in a separate copy, maintain both, and build the new one with a GitHub Action.
4. Use [impeccable](https://github.com/pbakaus/impeccable) for all UI work.
5. Open a PR and merge it once every check is green.

## State at a glance

| Part | State | Checked so far |
|---|---|---|
| Specs | Written | Read only |
| DeskDive, server | Code and tests written | Most of the code read, no problem found; clippy and tests: no result seen |
| DeskDive, desktop | Code and UI written, not finished | Nothing compiled that we know of |
| Mobile | Code and tests written | First run: one failure, a missing import, now added; not rerun |
| Current desktop CSS | Partly fixed | `tests/css.rs` written, not run |
| Rune: base and shared logic | Written | Dependencies and shared logic compile |
| Rune: pages | Most written, some missing | Home, tasks and workflows were reported to compile; no clippy, tests or pictures seen |
| `desktop-rune.yml`, release job | Written | Never run |
| impeccable, `PRODUCT.md`, `DESIGN.md` | Done | Launcher and engine never run |
| Version bump, PR | Not started | |

## 1. DeskDive computer control

Contract: [`specs/deskdive-computer-control.md`](specs/deskdive-computer-control.md).

- **Server** (`crates/serabot`): `computer_control.rs` (session, limits, the `pc_observe`, `pc_act` and
  `pc_status` tools), `runtime/screen.rs` (adds the newest screen to the outgoing model request only),
  `local_relay.rs`, `api/local.rs` (`POST /v1/local/computer/stop`, `computer` in the poll and the status),
  `gateway.rs` (critical tier, long preview, `approval_outdated`: an approval dies with its session).
  Tests: `computer_control/tests.rs`, `api/tests/computer_api.rs`, `runtime/screen_tests.rs`.
- **Desktop** (`crates/serabot-desktop`): `computer/install.rs` (pinned 0.4.2 archive, size and SHA-256),
  `computer/mcp.rs` (stdio client), `computer/control.rs` (session), `computer/config.rs`, `ui_computer.rs`.
  New dependency: `zip`.
- **Left:** format, compile, clippy and tests on both; a Windows-target check; review of the desktop half.
- **Never run against the real program.** DeskDive is a very new project and its Windows files are unsigned. The owner has to install it and try one view session and one control session.

## 2. Current desktop

An audit found these problems in `crates/serabot-desktop/assets`; the fixes were interrupted, so check each one:
undefined CSS variables, risk and status labels below 4.5:1 contrast, no visible focus in mail search,
`--accent` used for text, font sizes that ignore the text size setting, light-theme chip and code colours.
`crates/serabot-desktop/tests/css.rs` is meant to guard them. If a token changes, update `DESIGN.md`
and `crates/serabot-desktop-rune/src/app/theme.rs` too.

## 3. Mobile

New: `computer_models.dart`, `health_models.dart`, `screens/computer_cards.dart` (state and remote stop, never
start), `screens/health_cards.dart`, `screens/bot_catalog_screen.dart`, `test/v75_5_computer_test.dart`.
**Left:** `dart format`, `flutter analyze`, `flutter test`.

## 4. Rune desktop

Rules: [`specs/desktop-rune.md`](specs/desktop-rune.md). Crate: `crates/serabot-desktop-rune`, with its own workspace, lockfile, credentials,
data folder and update file.

- `src/app/mod.rs` (state, poll), `theme.rs`, `widgets.rs`, `shell.rs` (rail, banner, toasts, shortcuts, view-test helpers), `icons.rs`.
- `src/app/pages/`: one file or folder per page, each with `State`, `view` and `SCENES`.

| Page | State |
|---|---|
| chat, mail, bots, conversations, palette, connect | Written, not known to compile |
| home, tasks, workflows | Reported to compile |
| library, projects, integrations, providers, settings | Written, not known to compile |
| browser, memory, vault, logs | Written, not known to compile |
| usage | Barely started: `usage.rs` and `usage/remote.rs` only |

**Known gaps**
- The shared logic is out of step since the DeskDive work: `api.rs`, `capabilities.rs`, `lib.rs`, `local_folders.rs`, `session.rs` and the whole `computer/` folder. The CI check fails until this is copied.
- No computer control screen yet; the `zip` dependency is missing from its `Cargo.toml`.
- No voice recording (it needed WebView2).
- No picture of any page has been looked at yet, and the app has never been opened on Windows.

## 5. How to resume

1. **DeskDive, mobile and CSS first.** Run format, clippy and tests, and fix what they report.
2. **Copy the shared logic:** `python scripts/check-desktop-sync.py --copy`, then add `zip` to the Rune `Cargo.toml`.
3. **Compile the Rune app** in its folder, one page at a time, then finish usage and add the computer control screen.
4. **Look at every screen:** `cargo run -- --list-scenes`, then `cargo run -- --scene <name> --snap out.png --settle --size 920x620` and again at `1280x820`.
5. **Finish the release:** bump `Cargo.toml`, `Cargo.lock` and `pubspec.yaml` (`0.75.5+127`), fill the `<!-- -->` gaps in `release-0.75.5.md`, update the Layout section of `AGENTS.md` and `tasks/todo.md`.
6. **Run the full gate, review the diff, open the PR.**

Splitting the work into two PRs (DeskDive, mobile and CSS first, Rune second) would ship the first part sooner.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
(cd crates/serabot-desktop-rune && cargo fmt -- --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked)
(cd apps/serabot_mobile && flutter analyze && flutter test)
python scripts/check-desktop-sync.py
```

## Good to know

- **Build machine:** the PC used has no Microsoft C++ build tools, so builds ran in WSL. Memory is the limit: run one Rust build at a time. The first Rune build downloads its full git history and takes long. Helper scripts are in the git-ignored `private/0.75.5-tools/` on that PC.
- **Merging releases:** a version bump on `main` tags and publishes a release, and queues a server deploy that waits for the owner's approval.
- **impeccable:** do not run its launcher; it downloads an engine nobody has reviewed.
