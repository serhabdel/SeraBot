# Computer control on the member's own PC, through DeskDive

Status: approved by the owner (0.75.5). This is a deliberate, narrow exception to
the "no local-process runner" limit in `AGENTS.md`, next to Claude Code over ACP.
This document is the design; widening it needs a new one.

## Why

Bots can read a member's allowed folders, but they cannot use the programs on that
PC. [DeskDive](https://github.com/lymvista/DeskDive) is a native Rust desktop-control
runtime (MIT OR Apache-2.0) that exposes screen capture and input over MCP on stdio,
with a physical takeover (any mouse or key input pauses it), an `Esc Esc` stop, and a
local Confirm card that a remote caller cannot press.

## Shape

```
bot tool pc_observe / pc_act / pc_status
  -> gateway (allowlist, boundaries, approval, audit, blocklist)
  -> LocalRelay (server, in memory, per user; checks the session's bot)
  -> desktop long-poll  POST /v1/local/poll   (same poll as local folders)
  -> desktop checks its OWN session again (bot, expiry, action kind)
  -> deskdive.exe mcp   (child process, JSON-RPC lines on stdio)
  -> POST /v1/local/result/{id}
```

The server never connects to the PC. Windows desktop only; never on the server.

## Locks (all must hold)

1. **Installed by the person.** Settings › Computer control offers **Install**. The app
   downloads one pinned release asset over HTTPS from GitHub, checks its size and
   SHA-256 against constants compiled into the app, extracts only `deskdive.exe`, and
   checks nothing else from the archive. A mismatch deletes the file and says so.
2. **Session started at the PC.** Nothing runs until the person presses **Start** on the
   PC, choosing one bot, view-only or control, and 5, 15 or 30 minutes. Sessions never
   renew themselves, are never stored, and end on Stop, expiry, sign-out, app exit or
   when DeskDive reports a stop. A bot cannot start or extend one.
3. **Gateway approval.** `pc_act` is in `DESTRUCTIVE_TOOLS` with risk tier `critical`:
   each action is a normal approval bound to its canonical arguments. No new bypass.
4. **DeskDive's own gates.** Physical takeover, `Esc Esc`, and local Confirm stay on.
   SeraBot never answers, hides or automates a Confirm card.

## Pinned release

| | |
|---|---|
| Tag | `v0.4.2` |
| Asset | `deskdive-x86_64-pc-windows-msvc.zip` |
| Size | 6525609 bytes |
| SHA-256 | `1f327ca41c5c63f5c1246e41d80a4d2813bb3d4949fbf4a8949c67f90bc01003` |

Installed to `<local app data>\<app dir>\deskdive\0.4.2\deskdive.exe`; the exe's own
SHA-256 is recorded at install and checked before every launch. The app never runs a
`deskdive` found on `PATH` and never updates it silently.

## Child process

- One fixed command: `deskdive.exe --config <app-owned deskdive.toml> mcp`, no shell, no
  model-chosen arguments, no console window.
- Environment cleared, then only `SystemRoot`, `windir`, `TEMP`, `TMP`, `USERPROFILE`,
  `LOCALAPPDATA`, `APPDATA`. No keys, tokens or proxy settings.
- App-owned config: `speech = "disabled"`, `brain = "disabled"`, `decide = "local"`,
  `motor = "direct"`, `verify = "os"`; execution mode `standard` for control and `guide`
  for view-only. DeskDive therefore calls no model and sends nothing itself.
- Stopping sends `session_stop`, closes stdin, waits 2 s, then ends the process tree.
- Every reply is size-capped (4 MiB a line) and parsed as untrusted data.

## Wire contract

`POST /v1/local/poll` gains one optional key, sent only while a session is live (an older
server rejects unknown keys, so an idle app must not send it):

```json
{"roots": [], "wait_secs": 20,
 "computer": {"bot": "main", "mode": "view" , "expires_in_secs": 840, "state": "ready"}}
```

`mode` is `view` or `control`. `state` is `ready`, `paused`, `reviewing` or `stopped`.
Missing `computer` means no session. The server clamps `expires_in_secs` to 1800 and also
drops the session when the desktop has not polled for 45 s.

Relayed requests reuse `RelayRequest` with `root = "computer"`, `path = "."` and `op`:

| op | args | answer `text` (JSON) |
|---|---|---|
| `pc_observe` | `{"max_edge": 1280}` (640–1600) | `{"width","height","window","app","observation_id","jpeg_base64"}` |
| `pc_act` | `{"action": {...}}` | `{"status","detail"}` |
| `pc_stop` | `{}` | `{"status":"stopped"}` |

`status` is DeskDive's: `executed`, `verified`, `applied_unverified`, `reviewing`,
`planned`, `nack`, `failed`, or ours: `refused`.

Actions (exactly one key; points are normalised 0..1 over the last observation):

```json
{"click": {"x": 0.5, "y": 0.5, "button": "left", "count": 1}}
{"move": {"x": 0.5, "y": 0.5}}
{"drag": {"from": {"x":0.1,"y":0.1}, "to": {"x":0.2,"y":0.2}}}
{"scroll": {"x": 0.5, "y": 0.5, "delta": -3}}
{"text": "hello"}          // at most 2000 characters
{"key": ["Ctrl", "S"]}     // 1 to 4 keys
{"wait": {"ms": 500}}      // at most 5000
```

Not offered: `open_url`, `launch_app`, clipboard paste, annotations, recording,
screenshots to disk, DeskDive's daemon, uplinks or model roles.

`GET /v1/local/status` gains `"computer": null | {"bot","mode","state","expires_in_secs"}`.
`POST /v1/local/computer/stop` (no body) queues `pc_stop`, clears the server-side session at
once, audits `computer.stopped`, and answers `{"stopped": true|false}`. It is the remote
stop for the phone; there is no remote start.

SSE event `computer.session` `{state, bot, mode}` on start, stop and expiry.

## Screens and privacy

- A frame lives in memory only: the relay hands it to the turn that asked and it is added
  to the model request as an image marked untrusted. Only the newest frame is kept in the
  request; older ones become the text `[earlier screen omitted]`. Frames are never written
  to the database, artifacts, logs, transcripts or audit.
- Window titles pass the blocklist like other outgoing text.
- `text` actions: the approval card shows the text; audit stores the kind and length only.
- The consent sheet says plainly that everything visible on the screen goes to the bot's
  model provider while a session is live.

## Limits

One session per member. 120 actions and 120 observations per session; 30 s per call. A bot
that is not the session's bot gets `Computer control is on for <bot>, not for you`. A
member with no session gets a message saying to start one on the PC.

## Parity

Desktop owns install and start. Mobile shows the live session with a countdown and a Stop
button on Today, and `pc_act` approvals in the normal approvals list. The Rune desktop has
the same screens as the Dioxus one.

## Verification

Unit tests run against a synthetic MCP child that speaks the protocol. It is not called
working until the owner runs it once against the real DeskDive on their PC.
