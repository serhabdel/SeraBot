# Release 0.75.5 — Two desktops, one PC you can lend

SeraBot `0.75.5` lets a bot use your own computer while you watch, adds a second desktop app
built on Rune next to the current one, brings mobile level again, and makes `impeccable` the
standard for UI work.

## Computer control with DeskDive

A bot can look at your screen, or use the mouse and keyboard, during a session you start at the
PC. It runs through [DeskDive](https://github.com/lymvista/DeskDive), a separate program you
install from **Settings → Tools**. Design: [`docs/specs/deskdive-computer-control.md`](specs/deskdive-computer-control.md).

- **You start it, for a limited time.** One bot, view only or control, for 5, 15 or 30 minutes.
  Nothing on the server or on a phone can start a session.
- **Every action needs your approval.** `pc_act` is in the critical tier: no "always allow",
  no standing grant and no YOLO setting skips the card. `pc_observe` and `pc_status` only read.
- **Pinned program.** SeraBot accepts only DeskDive 0.4.2, checked by size and SHA-256. The
  publisher does not sign its Windows files, and the settings page says so before you install.
- **Screenshots are not kept.** Frames stay in memory, only the newest one, and what they show
  is treated as untrusted content.
- **Stop from anywhere.** The desktop banner, the phone and `POST /v1/local/computer/stop` all
  end the session.

## The Rune desktop

[`crates/serabot-desktop-rune`](../crates/serabot-desktop-rune) is a copy of the desktop app with its interface rewritten on
[Rune](https://github.com/anomalyco/rune): native drawing, no WebView2. Both apps are
maintained until one is chosen. Design: [`docs/specs/desktop-rune.md`](specs/desktop-rune.md).

- Installs next to the current app, with its own sign-in, data folder and updates.
- Own workspace and lockfile, so Rune (pre-release, pinned to one commit) cannot break the
  server or the current desktop.
- New workflow `desktop-rune`: format, lint, tests, a picture of every screen, and a Windows
  build. Releases carry `serabot-desktop-rune-latest-windows-x64.exe`; if that build fails, the
  rest of the release still ships.
- `scripts/check-desktop-sync.py` fails CI when shared logic changes in only one of the two.

### Rune desktop — known gaps in this release

The Rune crate compiles, lints, tests and builds in CI (`desktop-rune` workflow:
format, clippy, tests, a picture of every scene, a Windows build), and its shared
logic is kept equal to the Dioxus desktop by `scripts/check-desktop-sync.py`.
These pages are **not finished** and are accepted as known gaps for 0.75.5:

- the **usage** page is barely started (`usage.rs` + `usage/remote.rs` only);
- there is **no computer-control screen** yet (the shared `computer/` logic is
  synced but unwired in the Rune UI);
- **no voice recording** (it needed WebView2);
- the bots management `view` is unwired (no `Section::Bots` page);
- the app has never been opened as a real window on Windows and no scene
  screenshot has been reviewed by a human.

The Dioxus desktop remains the shipping app; the Rune edition installs next to
it with its own sign-in, data folder and updates.

## Windows desktop

- **Computer control** (above) lives in **Settings → Tools → Computer control**:
  install the pinned DeskDive, then start a view or control session for one bot.
- **Accessibility pass on the console styles**, now guarded by five static tests
  (`crates/serabot-desktop/tests/css.rs`): every CSS variable resolves, removed
  focus outlines keep a visible ring, text and status pills reach 4.5:1 contrast
  in both themes, and no literal px/rem font size bypasses the text-size
  preference. Fixed along the way: long-undefined `--surface-1`/`--fs-body-1`
  tokens and eight hardcoded font sizes (markdown headings, code, mail subject).

## Android app

- **Computer session card on Today**: the live session with its mode, state and
  countdown, and a **Stop** button — the phone can end a session, never start one.
- **`pc_act` approvals** appear in the normal approvals list with the action
  details; there is no "always allow" for them.
- **Health cards in Usage Insights**: bot health (bots needing attention) and
  storage health (last backup/restore), plus the new **bot catalog** screen
  reached from the Bots screen.
- `StatusChip` labels wrap instead of overflowing at large text sizes.

## UI standard

`.claude/skills/impeccable` (Apache-2.0) is now the skill for all UI work, with
[`PRODUCT.md`](../PRODUCT.md) and [`DESIGN.md`](../DESIGN.md) as its context. Its optional engine binary is not included and
not run.

## Upgrade notes

- **Computer control is opt-in and per PC.** Nothing changes until a person
  installs DeskDive from **Settings → Tools → Computer control** and presses
  Start. The pinned DeskDive 0.4.2 publisher does not sign its Windows files;
  the settings page says so before installing. Sessions never start from a bot,
  the server or a phone, and every `pc_act` action needs an approval.
- **No data migration.** The release adds tables and columns in place; existing
  bots, conversations, credentials and quotas are untouched.
- **Mobile and desktop stay in lockstep** for the server-backed surfaces above.
- The Rune desktop installs **next to** the current app with its own sign-in,
  data folder and updates; the current desktop remains the default.
