# Release 0.74.47 — Chat History Opacity, Long-Chat Indice Scroller & Admin Invitee Management

## 1. Chat History Card & Floating Surface Opacity
- **Opaque elevated surfaces (`app.css`, `system.css`)**: Added `--surface-elevated` and switched `--glass`, `--glass-sheet`, and `--card-bg` to solid, high-contrast surfaces in both Light and Dark themes so transcript text never bleeds through `.chat-switcher-menu`, `.row-menu`, `.menu`, or sheets.
- **Backdrop separation**: Added a soft scrim (`.chat-switcher-scrim`) and deeper layered shadow + tinted header (`var(--surface-2)`) to the Chat History card.

## 2. Chat View Indice Scroller (Long-Chat Navigator)
- **Pure turn index (`chat_index.rs`)**: Builds a 1-based prompt index with sanitized snippets, timestamps, and pinned-reply attribution (`MIN_INDEX_ENTRIES = 3`), tracking the active turn as you scroll and sampling up to `48` ticks on very long chats.
- **Right-edge rail & expandable Turn Index card (`ui/chat.rs`, `system.css`)**: Floating right-edge notch rail with tick previews, active/pinned indicators, Top/Latest shortcuts, and an expandable searchable Turn Index card (`#N` or keyword filter).
- **Virtualized jump fix**: Unified `jump_to_message_id` updates `feed_anchor` + `at_bottom` and highlights the target message with `.msg-jump-flash`, fixing pinned-message jumps outside the current virtualized window.

## 3. Server Admin Invitee, Member, Provider Grant & Audit Management
- **Migration `0057_invite_management.sql` & Store (`store.rs`, `auth.rs`)**: Adds `id`, `uses_total`, `label`, and `revoked_at` to `invites` (never storing raw invite codes), plus `list_invites` and `revoke_invite` (enforced in `invite_is_redeemable` and `consume_invite`).
- **Admin Invite API (`api/accounts.rs`, `api/mod.rs`)**: Adds `GET /v1/auth/invites` (returns invites, `auth_enabled`, `max_users`, `user_count`) and `DELETE /v1/auth/invites/{id}`, and extends `POST /v1/auth/invites` with optional `expires_in_hours` and `label`.
- **Desktop Settings & Contract Fixes (`api/extra.rs`, `ui_members.rs`, `ui_settings_page.rs`, `ui/settings_view.rs`)**:
  - Fixed `SettingsSection::{Members, Audit, Admin}` visibility gating from `can_admin()` to `is_admin()`, and added a **Circle & invites** shortcut card inside `Admin`.
  - Fixed `create_invite` JSON body/response (`code`), `/v1/admin/grants` provider-grant shape & `POST`/`DELETE` routes, and `/v1/audit` envelope parsing (`audit`, integer `id`, `at`, `actor`).
  - Rebuilt `MembersView` with full invite creation (note, uses, expiry), one-time copyable reveal + invite guide, invite list + Revoke, Member Enable/Disable, and Shared AI Provider Grant management.
