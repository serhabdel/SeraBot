# Product

<!-- impeccable:product-schema 1 -->

Written without an interview, from the repository. Lines marked *(inferred)* are
readings of the code and docs, not owner statements.

## Platform

adaptive

One product on two families: Windows desktop apps and an Android app built with
Flutter. There are two desktop apps, one on Dioxus (WebView2) and one native on
Rune. Both are kept until the owner picks one. Desktop follows desktop habits,
mobile follows Material. The server also has a few console web pages (landing,
sign-in, health, downloads), which are not the product surface.

## Users

- One owner who runs the server, sets prices and limits, sends invites and reads
  the audit records. The owner cannot read a member's credentials.
- An invitation-only circle of up to about ten members. Each has a private
  workspace: chats, bots, memory, files, mail, connectors and vault.
- *(inferred)* Members are not developers. They come back through the day to ask
  for work, check on it, approve actions and collect the results, at a desk on
  Windows and briefly on a phone.

## Product Purpose

A self-hosted team of AI bots for a small trusted circle. Members give bots work
(chat, mail, documents, research, scheduled routines) and the bots use tools on
their behalf, with approval before effects that need it. *(inferred)* Success
means a member can tell what a bot did, what it is waiting for and what failed,
and can act on it without help.

## Positioning

Deterministic Rust around bounded model calls: one binary, one database, every
tool call through one gateway with approvals, policy and audit, and data isolated
per member. Members bring their own model accounts and can use them without
giving anyone else access.

## Operating Context

- Channels: desktop, mobile, Telegram, a linked WhatsApp number.
- Recurring work: chat turns, approvals, a unified triage lane, routines and
  pipelines, document and mail handling, a daily brief.
- Long turns and background work are normal. Work can fail partway, and an
  outside effect with an unknown outcome is never repeated blindly.

## Capabilities and Constraints

- Mobile matches every server-backed desktop feature. Features that only exist on
  a PC (local folders, Claude Code, network relay, local language server) stay on
  desktop.
- No open self-signup, no web app beyond the console pages, no free-form
  bot-to-bot chatter.
- Secrets are write-only. Never ask for a secret for something that cannot run.
- Never present a live integration as verified unless it ran against the real,
  approved account.
- Terms used in the interface: bot, chat, approval, routine, workflow, skill,
  memory, library, project, connector, plugin, vault.

## Brand Commitments

- Name: SeraBot. Logo: `crates/serabot/assets/brand/`.
- Voice: plain sentences, sentence case, no jargon, no em dashes. Say what
  happened and what to do next.

## Evidence on Hand

- Real screens and behaviour in the code. No testimonials, benchmarks, pricing or
  user research are recorded here; do not invent them.
- Public content and examples must be synthetic.

## Product Principles

1. The member stays in control: effects are visible, approvals are specific and
   can be refused.
2. Show the real state, including waiting, partial and failed.
3. One member never sees another member's data.
4. Untrusted content (tool output, web pages, mail) never reads as an
   instruction from SeraBot.
5. *(inferred)* Calm, dense enough for daily work, nothing decorative that slows a
   repeated task.

## Accessibility & Inclusion

WCAG AA contrast, visible keyboard focus, full keyboard use on desktop, reduced
motion, and a text size setting. Status is never carried by colour alone.
