# SeraBot 0.74.42

Release date: 2026-11-29  
Scope: Configurable SMTP/IMAP sender display names & `Reply-To`, RFC & anti-spam MIME/SMTP deliverability hardening, pre-send spam-risk linter, and read-only DNS/domain deliverability diagnostics (including Hostinger DNS guidance).

## 1. Configurable Sender Display Name & Identity (`from_name`, `from`, `reply_to`)

Previously `MailCredentials` only stored `username` and an optional `from` override without a separate display name field, causing recipients to see raw login usernames instead of a clean person/company name, with no quick way to configure it from Mail settings.

- **Per-account `from_name` & `reply_to`** (`crates/serabot/src/mail.rs`, backwards-compatible `#[serde(default)]` on `MailCredentials` and `MailAccountInfo`):
  - Validates display names (`<= 128` chars, no control chars) and `Reply-To` email syntax.
  - Formats outgoing `From:` headers with RFC 5322 quoting (ASCII specials) and folded RFC 2047 UTF-8 Base64 words (`format_mailbox`, `formatted_from_header`), while keeping SMTP `MAIL FROM:<addr>` aligned on the pure sender email address (`from_address`).
- **Update identity without password re-entry**:
  - Added `PUT /v1/mail/identity` (`crates/serabot/src/api/mail.rs`, UID-scoped, policy-scanned, audited as `mail.identity_updated`).
  - Added **Sender display name**, **From address**, and **Reply-To address** fields to the Integrations -> Mail form (`crates/serabot-desktop/src/ui_connectors.rs`) and a **Sender & Delivery** dialog directly inside the Mail workspace (`MailSenderModal` in `crates/serabot-desktop/src/ui_mail.rs`).
  - `MailComposeModal` now displays a `From:` preview strip with a one-click **Set display name** shortcut when blank.
- **Self-healing `501 5.5.4 Invalid FROM` fix (immediate & scheduled sends)**:
  - Legacy mailboxes that stored a bare display name or `"Name addr"` string in `From` are automatically healed at send time (`parse_from_field` + strict RFC 5321 `is_valid_smtp_addr` guard in `from_address` and `smtp_send`), recovering the display name into the RFC 5322 `From:` header and sending a strictly valid email in `MAIL FROM:<addr>` — fixing `501 5.5.4 Invalid FROM: Invalid character in localpart` on Hostinger and strict MTAs.
  - Saving `From address` in `POST /v1/mail/connect` or `PUT /v1/mail/identity` validates RFC 5321 address syntax up front without locking out legacy stored credentials.
  - Permanent SMTP `5xx` rejections (`is_permanent_smtp_error`) are no longer retried blindly by the scheduled-mail worker (`scheduler.rs`).

## 2. SMTP / MIME Anti-Spam & Deliverability Hardening

Fixed multiple protocol and MIME formatting issues in `crates/serabot/src/mail.rs` that triggered common SpamAssassin / Rspamd rules and risked DKIM invalidation in transit:

- **Aligned FQDN `EHLO`, `Message-ID`, and `Content-ID`**:
  - Replaced hardcoded `EHLO serabot.local` with the aligned ASCII sender domain FQDN (`sender_domain`, falling back to `smtp_host`, and `localhost` only on loopback).
  - Replaced `<uuid@serabot>` in `Message-ID:` with `<uuid@<sender_domain>>`.
  - Rewrote `@serabot` `Content-ID`s (`signature-logo`, `inline-*`, `sig-img-*`) on send to `@<sender_domain>` while preserving stored signature HTML `cid:` references seamlessly.
- **RFC 2045 Quoted-Printable encoding (`encode_quoted_printable`)**:
  - Switched `text/plain` and `text/html` parts from raw `8bit` to `quoted-printable` wrapped at `<= 76` chars per line, escaping trailing spaces/tabs and leading dots so intermediate relays never re-wrap lines and break DKIM signatures.
- **RFC 2047 header word folding (`encode_rfc2047_words`)**:
  - Splits long UTF-8 subjects and display names cleanly on character boundaries so every encoded word stays strictly under 75 octets.
- **Complete HTML document wrapper & plain-text sync**:
  - Wraps partial HTML bodies in `<!DOCTYPE html><html><head><meta charset="utf-8">...</head><body>...</body></html>` (`wrap_html_document`) and derives a clean `text/plain` alternative (`html_to_plain_text`) when plain text is empty or mismatched.
- **RFC 2231 / RFC 6266 attachment filenames**:
  - Emits ASCII fallback `filename="..."` plus `filename*=UTF-8''...` for non-ASCII attachment filenames, alongside `Reply-To:` when configured.

## 3. Pre-Send Spam-Risk Linter & Domain Deliverability Diagnostics

- **Pure-Rust pre-send linter (`mail_ux::analyze_deliverability`)**:
  - Flags missing sender display names, empty/ALL-CAPS/excessive-punctuation subjects, high-precision promotional trigger phrases, URL shorteners (`bit.ly`, `tinyurl.com`, etc.), mismatched `<a href>` link hosts, image-only HTML, excessive link density, risky executable/script attachments, and mismatched `Reply-To` domains.
  - Surfaced live non-blockingly in Desktop Mail Compose (`compose_deliverability_warnings` in `crates/serabot-desktop/src/mail_view.rs`), via `POST /v1/mail/deliverability/check`, and inside `mail_send` / `mail_draft` tool results.
- **Read-only DNS & configuration check (`GET /v1/mail/deliverability`)**:
  - Evaluates sender display name, `From:` vs SMTP login domain alignment, TLS transport, and public DNS records (SPF `v=spf1`, DKIM selectors including `hostingermail-a/b/c._domainkey`, DMARC `_dmarc`, and MX) with actionable Hostinger DNS fix tips and graceful `unknown` fallback when DNS lookup is unavailable.

## Verification

- Verified locally in synthetic unit and Axum API tests (`mail.rs`, `mail_ux.rs`, `mail_api.rs`, `mail_view.rs`, `api.rs`).
- Live Hostinger / external SMTP / public DoH DNS lookups were not executed against a live owner mailbox during automated CI tests.
