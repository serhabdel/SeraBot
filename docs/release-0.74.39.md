# Release 0.74.39 — Live view hardening + chat polish

Patch batch on top of 0.74.38. No product-boundary changes.

## Browser live view (hardening)

- The screencast width now follows the pane: resizing mid-stream restarts the
  cast with the new width, and a takeover re-clamp does the same.
- A client that joins a running stream (dock + focus view, or a reconnect
  after an SSE drop) gets the last picture immediately.
- A download the bot itself started is never offered as a save-to-PC card.
- A dialog storm keeps one held dialog per tab; the active tab's dialog is
  the one surfaced, and answering it reveals the next.
- Every live input (`POST .../input`, `.../input/batch`) is audited as
  `browser.live_input` / `browser.live_input_batch` — by kind only; typed
  text and keys are never logged (they can be secrets).
- New kill switch `[browser] live_adaptive = false` (default `true`): the
  console then uses one fixed cadence and quality (500 ms, q60) instead of
  the adaptive bot-driven 1200 ms / q50. Exposed in the
  `GET /v1/browser/sessions` envelope as `live_adaptive`.
- Approval parity is unchanged: a bot whose list asks before `browser_click`
  also asks before `browser_mouse`, `browser_drag` and `browser_dialog`
  (covered by a test).

## Live view chrome (desktop)

- A slim strip on top of the live picture: page title, a "You are driving" /
  "Bot is driving" chip, a "Live stream" badge while the frame stream runs,
  and a Reload button while you hold control.

## Chat

- Pin / unpin any message in a chat (`GET/POST /v1/conversations/{id}/pins`,
  `DELETE .../pins/{message_id}`, migration 0054, UID-scoped, audited as
  `conversation.pin` / `conversation.unpin`). Pinned messages show in a strip
  above the transcript with an unpin button; each message's action bar offers
  Pin / Unpin.
- Branch from a message: `POST /v1/conversations/{id}/branch` creates a new
  direct chat ("Branch of …") that remembers `conversation:message` in the new
  `branched_from` column; the desktop action opens it on arrival.
- The composer's send button morphs in place into Stop while a reply runs
  (same spot, cross-fading color and icon) instead of swapping buttons.

## Settings

- A sticky Save/Discard bar at the bottom of the Settings hub while the open
  section holds unsaved edits. The Bot work limits card (Chat) opts in first;
  other sections join by calling `mark_settings_dirty`.

## Core

- Turn-loop invariant test: a finished turn is terminal, delivered once, and
  its tool executions are audited (`tool.completed`) for the acting user.
- Restore drill test: a backup decrypts to a file the store reopens with its
  members and messages intact (the full "back up and test" loop plus reopen).

## Upgrade

Update the server and the desktop together; the mobile app build is
`0.74.39+113`. Older clients keep working: `live_adaptive`, pins and the
chrome strip are simply absent on an older server.

## Verification note

Tests use scripted DevTools servers, wiremock model servers and synthetic
fixtures. Live sites, a real browser and a server deployment were not
exercised.
