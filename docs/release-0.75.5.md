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

<!-- RUNE-GAPS -->

## Windows desktop

<!-- DESKTOP -->

## Android app

<!-- MOBILE -->

## UI standard

`.claude/skills/impeccable` (Apache-2.0) is now the skill for all UI work, with
[`PRODUCT.md`](../PRODUCT.md) and [`DESIGN.md`](../DESIGN.md) as its context. Its optional engine binary is not included and
not run.

## Upgrade notes

<!-- UPGRADE -->
