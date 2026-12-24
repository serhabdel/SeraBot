# 0.75.5 — work in progress and how to resume

Snapshot of 2026-12-23, branch `feat/v0.75.5`, updated 2026-12-24 after the first
verification pass. **Do not merge this state yet.** The main workspace and mobile now
pass their full gates; the Rune crate is mid-repair (see section 4). The version is
still `0.75.4` in the main workspace and the mobile app (only the Rune crate says
`0.75.5`). Delete this file when the release is ready.

## Goal

1. Integrate [DeskDive](https://github.com/lymvista/DeskDive) into the desktop app.
2. Keep improving the current desktop app, and bring mobile level.
3. Rewrite the desktop on [Rune](https://github.com/anomalyco/rune) in a separate copy, maintain both, and build the new one with a GitHub Action.
4. Use [impeccable](https://github.com/pbakaus/impeccable) for all UI work.
5. Open a PR and merge it once every check is green.

## State at a glance (verified 2026-12-24)

| Part | State | Checked so far |
|---|---|---|
| Specs | Written | Read |
| DeskDive, server | **Gate green** | fmt, clippy `-D warnings`, tests: computer_control 21/21, screen_tests 4/4, serabot lib 2493 passed 0 failed |
| DeskDive, desktop | **Gate green** | Compiles, clippy clean, serabot-desktop lib 947 passed 0 failed; independent security review: all 8 spec locks PASS (2 low items for the owner, below) |
| Mobile | **Gate green** | `flutter analyze` clean, 352/352 tests (a real StatusChip overflow fixed) |
| Current desktop CSS | **Guard green** | `tests/css.rs` 4/4; undefined `--surface-1`/`--fs-body-1` fixed |
| Main workspace gate | **Green end-to-end** | `cargo fmt --check` + `clippy --workspace --all-targets -D warnings` + `test --workspace --locked` all exit 0 |
| Rune: base and shared logic | Synced | `check-desktop-sync.py --copy` done (89 shared files match), `zip` added to its Cargo.toml + lockfile |
| Rune: pages | **Mid-repair** | Delimiter fragments fixed; ~91 API-drift errors vs the pinned rune-kit rev being fixed in a parallel session (branch `vibe/075.5-rune-fix`) |
| `desktop-rune.yml`, release job | Written | Never run |
| impeccable, `PRODUCT.md`, `DESIGN.md` | Done | Launcher and engine never run (do not run the launcher) |
| Version bump, PR | Not started | Blocked on the Rune gate |

## 1. DeskDive computer control

Contract: [`specs/deskdive-computer-control.md`](specs/deskdive-computer-control.md).

- **Server** (`crates/serabot`): `computer_control.rs`, `runtime/screen.rs`, `local_relay.rs`,
  `api/local.rs`, `gateway.rs` wiring. Tests: `computer_control/tests.rs`,
  `api/tests/computer_api.rs`, `runtime/screen_tests.rs`.
- **Desktop** (`crates/serabot-desktop`): `computer/install.rs`, `computer/mcp.rs`,
  `computer/control.rs`, `computer/config.rs`, `ui_computer.rs`.
- **Fixed during verification:** clippy (needless return, private import, `ok().expect()`);
  test rigs bound approvals to a turn id with no turn row (rig now creates a real task +
  turn) and inserted a provider under the reserved id `default` (now a named provider the
  bot routes through); settings-section count updated for the new ComputerControl section.
- **Security review (2026-12-24, all 8 locks PASS):** pinned install with size+SHA-256 and
  per-launch exe hash; PC-only session start, 5/15/30 min, never renewed; `pc_act` critical
  tier, no standing grant/YOLO bypass; fixed child command, cleared env, app-owned config,
  4 MiB line cap; wire ops limited to the contract; frames memory-only, newest-only,
  untrusted; 120/120 limits, 30 s calls, remote stop only. **Two low items need the owner:**
  1. the desktop's own bot re-check is dead code (the server never puts `bot` in relayed
     args; enforcement is server-side only) — spec-internal tension, decide whether to add
     `bot` to the wire args or drop the check;
  2. `action_block_enabled = false` in the app-owned deskdive.toml is not in the spec —
     confirm against DeskDive 0.4.2 docs that this does not disable a safety feature.
- **Never run against the real program.** DeskDive is a very new project and its Windows
  files are unsigned. The owner has to install it and try one view session and one control
  session.

## 2. Current desktop

The CSS audit items are now guarded by `crates/serabot-desktop/tests/css.rs` (4 tests, all
green): undefined variables, focus-ring replacements, 4.5:1 text contrast, status-pill
contrast. Fixed during verification: `--surface-1` (never defined; card backgrounds now use
`--surface`, fallback sites keep their effective value) and `--fs-body-1` (now `--fs-body`,
so the text-size preference reaches those rules). If a token changes, update `DESIGN.md`
and `crates/serabot-desktop-rune/src/app/theme.rs` too.

## 3. Mobile

New: `computer_models.dart`, `health_models.dart`, `screens/computer_cards.dart` (state and
remote stop, never start), `screens/health_cards.dart`, `screens/bot_catalog_screen.dart`,
`test/v75_5_computer_test.dart`. **Gate green:** `dart format` on the new files,
`flutter analyze` clean, 352/352 tests. Fixed during verification: `StatusChip` label now
wraps (`Flexible`) instead of overflowing at 2x text scale. Merged from branch
`vibe/075.5-mobile`. One observation for later: `StorageHealth.fromJson` uses `as bool?`
casts that would throw on a malformed server value rather than parse tolerantly.

## 4. Rune desktop

Rules: [`specs/desktop-rune.md`](specs/desktop-rune.md). Crate: `crates/serabot-desktop-rune`, with its own workspace, lockfile, credentials,
data folder and update file.

- `src/app/mod.rs` (state, poll), `theme.rs`, `widgets.rs`, `shell.rs`, `icons.rs`;
  `src/app/pages/`: one file or folder per page, each with `State`, `view` and `SCENES`.
- **Done since the snapshot:** shared logic synced from the Dioxus desktop
  (`python scripts/check-desktop-sync.py --copy`; 89 shared files match), `zip` dependency
  added (Cargo.toml + lockfile), two leftover mid-edit delimiter fragments in
  `settings/account.rs` removed.
- **In progress (parallel session, branch `vibe/075.5-rune-fix`):** ~91 compile errors,
  mostly API drift vs the pinned rune-kit rev (missing methods `Button::label`,
  `El::ellipsis/clip/hover_bg/text_right/text_center`, `Type::code/heading`; wrong arity;
  tuple indexing; unresolved imports). Fix by adapting page code to the real cached rune
  sources, never by changing the pinned rev.
- **Known feature gaps (not compile errors):** the usage page is barely started
  (`usage.rs` + `usage/remote.rs` only); no computer control screen yet; no voice recording
  (it needed WebView2); no picture of any page has been looked at and the app has never
  been opened on Windows.

## 5. How to resume

1. **Wait for / review the Rune repair** (branch `vibe/075.5-rune-fix`), merge it, then run
   the Rune gate: `(cd crates/serabot-desktop-rune && cargo fmt -- --check && cargo clippy
   --all-targets --locked -- -D warnings && cargo test --locked)`.
2. **Finish the Rune feature gaps:** usage page, computer control screen; then look at every
   screen: `cargo run -- --list-scenes`, then `cargo run -- --scene <name> --snap out.png
   --settle --size 920x620` and again at `1280x820`.
3. **Answer the two owner items** in section 1 (dead bot re-check, `action_block_enabled`).
4. **Finish the release:** bump `Cargo.toml`, `Cargo.lock` and `pubspec.yaml`
   (`0.75.5+127`), fill the `<!-- -->` gaps in `release-0.75.5.md`, update the Layout
   section of `AGENTS.md` and `tasks/todo.md`.
5. **Run the full gate, review the diff, open the PR.**

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
(cd crates/serabot-desktop-rune && cargo fmt -- --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked)
(cd apps/serabot_mobile && flutter analyze && flutter test)
python scripts/check-desktop-sync.py
```

## Good to know

- **Build machine:** this PC (Windows, MSVC on PATH via Git Bash, ~31 GB RAM). Memory is
  the limit: run one Rust build at a time, `CARGO_BUILD_JOBS=4`. The first Rune build
  downloads its full git history and takes long; it is cached now.
- **Merging releases:** a version bump on `main` tags and publishes a release, and queues a
  server deploy that waits for the owner's approval.
- **impeccable:** do not run its launcher; it downloads an engine nobody has reviewed.
- **Verified gate results live in the commit history** of `feat/v0.75.5` (fmt, clippy fixes,
  test-rig fixes, CSS token fixes, mobile merge) — this file only summarizes.
