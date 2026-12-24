---
name: SeraBot
description: Calm violet-accented workspace for a small circle and its bots.
colors:
  light-bg: "#f6f5fb"
  light-surface: "#ffffff"
  light-surface-2: "#efedf8"
  light-label-1: "#1a1a24"
  light-label-2: "#43434f"
  light-label-3: "#5d5d6a"
  light-accent: "#6d3fe0"
  light-accent-hover: "#5c2fcf"
  light-accent-ink: "#5b2fc9"
  light-accent-2: "#0862bd"
  light-danger: "#c4001d"
  light-ok: "#10691f"
  light-warn: "#9a4a00"
  dark-bg: "#0e0d14"
  dark-surface: "#17161f"
  dark-surface-2: "#1f1e29"
  dark-label-1: "#f2f2f5"
  dark-label-2: "#c2c1cc"
  dark-label-3: "#9b9aa6"
  dark-accent: "#7352e8"
  dark-accent-hover: "#6642d9"
  dark-accent-ink: "#b9a6ff"
  dark-accent-2: "#5aa8ff"
  dark-danger: "#ff6259"
  dark-ok: "#3dd17a"
  dark-warn: "#f5c542"
typography:
  hero: { fontSize: "28px", fontWeight: 700, letterSpacing: "-0.03em" }
  display: { fontSize: "22px", fontWeight: 600, letterSpacing: "-0.02em" }
  title: { fontSize: "16px", fontWeight: 600, letterSpacing: "-0.02em" }
  body: { fontFamily: "Segoe UI Variable Text, Segoe UI, system-ui, sans-serif", fontSize: "15px", lineHeight: 1.5 }
  body-2: { fontSize: "14px" }
  caption: { fontSize: "13px" }
  micro: { fontSize: "12px", fontWeight: 600 }
  mono: { fontFamily: "Cascadia Code, Cascadia Mono, Consolas, monospace" }
rounded:
  xs: "6px"
  sm: "10px"
  md: "14px"
  card: "16px"
  lg: "20px"
  pill: "999px"
  avatar: "9px"
spacing:
  "1": "4px"
  "2": "8px"
  "3": "12px"
  "4": "16px"
  "5": "24px"
  "6": "32px"
components:
  button-primary: { backgroundColor: "{colors.light-accent}", textColor: "{colors.light-surface}", rounded: "{rounded.sm}", padding: "6px 12px", height: "30px" }
  button: { backgroundColor: "{colors.light-surface-2}", textColor: "{colors.light-label-1}", rounded: "{rounded.sm}", padding: "6px 12px", height: "30px" }
  field: { backgroundColor: "{colors.light-surface-2}", textColor: "{colors.light-label-1}", rounded: "{rounded.sm}", padding: "6px 10px", height: "32px" }
  card: { backgroundColor: "{colors.light-surface}", rounded: "{rounded.card}", padding: "16px" }
---

# Design System: SeraBot

Records what exists. Desktop source: `crates/serabot-desktop/assets/` (`app.css`
tokens, `system.css` shared surfaces and chat, `foundation.css`, `ux.css` loaded
last, then per page `settings.css`, `mail.css`, `runs.css`). Mobile:
`apps/serabot_mobile/lib/theme.dart`. Native:
`crates/serabot-desktop-rune/src/app/theme.rs` mirrors these tokens; change both
together.

## Overview

An operating tool, not a showcase. Neutral surfaces, one violet accent, three
semantic colours, short motion, flat crisp panels. Light is the default, dark is
a choice, and mobile can also follow the system.

**Where desktop and mobile differ:** `app.css` wins for colour, meaning and copy.
Material 3 wins on mobile for font, navigation, component shapes and touch size.

## Colors

The list in the frontmatter is the whole palette. Roles:

| Role | Token | Use |
| --- | --- | --- |
| Page, plane, inset | `--bg`, `--surface`, `--surface-2` | Also `--card-bg`, `--surface-elevated`, `--glass-sheet` for cards, popovers, menus |
| Text | `--label-1`, `--label-2`, `--label-3` | Primary, secondary, quiet |
| Action fill | `--accent`, `--accent-hover`, `--on-accent` #ffffff | Filled buttons, checked switch, focus ring |
| Accent text | `--accent-ink` | Accent-coloured words and links. Do not use `--accent` for text in dark |
| Status | `--ok`, `--warn`, `--danger` with `-soft` tints | Always with a word or icon |
| Info | `--accent-2` | Running state, gradients |
| Lines and washes | `--hairline`, `--hairline-strong`, `--hover`, `--active`, `--scrim` | Alpha of white (dark) or near black (light) |

Soft tints are 8 to 12% alpha in light, 13 to 24% in dark. Bot identity uses a
per-bot hue as a low-alpha letter tile (`--tile-*`); it never carries state.
Code highlighting uses `--tok-kw/str/com/num` on `--code-bg`. Email HTML is
rendered on white in both themes on purpose.

**Mobile:** `ColorScheme.fromSeed(#6D4AFF)` generates both themes; light scaffold
is `#FAF8FF`. These differ from desktop `#6d3fe0` and `#f6f5fb`. Desktop wins:
move mobile to the desktop values when the theme is next touched. Screens also
hard-code amber and other colours outside the scheme.

## Typography

Desktop uses the Windows UI face, with Cascadia for code and the bundled Caveat
("SeraBot Hand") only for `:::hand` notes. Roles are the `--fs-*` tokens above;
message text is `--fs-msg`. Numbers that update use tabular figures.

Text size setting (`data-text` on `.root`):

| Token | Small | Default | Large |
| --- | --- | --- | --- |
| micro / caption | 11 / 11 | 12 / 13 | 12 / 13 |
| body-2 / body / msg | 12 / 13 / 14 | 14 / 15 / 15 | 15 / 16 / 17 |
| title / display / hero | 15 / 19 / 24 | 16 / 22 / 28 | 18 / 25 / 31 |

Use the tokens, never pixel sizes. 11px is the floor.

**Mobile:** Material 3 type on the platform font, scaled by the system text size.
Mobile wins on mobile. **Rune:** ui 14/20, small 12/16, body 15/23, page title 22,
section 16.

## Layout

Desktop is a three-pane workspace: rail 72px, list 268px, content, with optional
inspector 380px or dock 400px. Chat column max 760px. Panes become overlays under
1100px and narrow further under 920px. Card grids are
`repeat(auto-fill, minmax(300px, 1fr))` with 16px gaps. Spacing is a 4px base
(`--sp-1` to `--sp-6`); much older CSS still uses raw pixels.

Mobile uses a bottom navigation bar with labels always shown, full-width lists
and bottom sheets.

## Elevation & Depth

Depth comes from surface steps and hairlines first.

- `--shadow-1`: cards and composer at rest.
- `--shadow-2`: hover lift, menus, toasts, sheets.
- `--shadow-3`: the deepest overlays.
- `--card-shadow` adds a 1px inner top highlight.

No `backdrop-filter` blur anywhere. It softens text and creates stacking traps in
WebView2. `system.css` turns it off and a test enforces that.

Mobile cards are flat (elevation 0) on `surfaceContainerLow`.

## Shapes

Radius 6, 10, 14, 20, pill; shared cards use 16; composer 18; avatars 9. Controls
use 10, menus and banners 14, sheets 20. Mobile: cards 16, inputs 24, other
corners mostly 8, 12 and 14. Mobile wins on mobile. Rune currently uses
4, 6, 10, 14, 20, which is one step tighter than desktop; desktop wins.

## Motion

| Token | Value | Use |
| --- | --- | --- |
| `--dur-press` | 100ms, scale 0.97 | Press |
| `--dur-1` | 140ms | Hover, menu |
| `--dur-fade` | 160ms | Fades |
| `--dur-2` | 240ms | Sheet, card |
| `--dur-3` | 320ms | Panels, list entry (28ms stagger, first 8) |

Easing: `--ease` (0.32, 0.72, 0, 1), `--spring` (0.2, 0.8, 0.2, 1),
`--spring-pop` (0.34, 1.3, 0.64, 1). Motion reports a change of state and never
delays input. Reduced motion (system setting or the app switch) removes travel
and loops. Mobile uses `motionDuration` and drops page transitions when Android
removes animations.

## Components

- **Buttons** (`.btn`): 30px, `.sm` 26px, `.icon` 30x30. Variants: default,
  `.primary` (one per view, flat fill), `.ghost`, `.danger` (tinted). Disabled is
  50% opacity; a disabled primary loses its fill instead. Mobile: `FilledButton`,
  `OutlinedButton`, `TextButton`, padded touch targets.
- **Rows** (`.row`, list rows, menu items): 8 to 10px gaps, `--hover` then
  `--active`, 30px minimum. Actions sit at the end of the row.
- **Panels and cards** (`.card`): opaque, 1px `--glass-edge` border, 16px padding,
  12px gap, title then supporting text then actions at the bottom. One card level
  only. Inside a card use rows and dividers, not another card.
- **Fields** (`.field`, `.input`, `.select`, `.textarea`): visible label above,
  accent border plus soft ring on focus, `.invalid` plus `.field-error` text
  under the field. Secrets use a masked field with Show and Hide.
- **Choices**: `.seg` segmented control (labels never wrap), `.switch` 38x22.
- **Chips and pills** (`.chip`, `.pill`, `.status-chip`): pill shape, tint plus
  word; status chips add an icon. `.chip.mono` for identifiers.
- **Dialogs** (`.sheet`): centred, `min(520px, 100vw - 48px)`, max 72vh, head,
  scrolling body, footer with actions at the right, scrim behind, Escape closes.
  Use `alertdialog` for destructive confirmation. Mobile: `AlertDialog` to
  confirm, bottom sheet to choose or edit.
- **Toasts** (`.toast`): bottom centre pill, `.err` tinted. Short confirmations
  only; anything the member must act on stays on screen as a banner or card.
  Mobile: `SnackBar`.
- **Banners** (`.banner`, `.warn`, `.err`, `.info`): filled only when action is
  needed. A passing system note is one quiet centred line (`.sys-note`).
- **Approval card**: says in plain words what will happen, shows the risk tier as
  a word, keeps payload details collapsed.
- **Empty** (`.empty`): icon, title, one sentence (max 46ch), one action.
- **Loading** (`.skeleton`, `.spinner`): skeletons shaped like the content; spinner
  only inside a control or a short wait. Long turns show a live step and Stop.
- **Error**: what happened and what to do, next to where it happened, with retry
  when retrying is safe. Never offer a blind retry of an outside effect.

## Copy

Plain sentences, sentence case, no jargon, no em dashes. Buttons name the action
("Save changes", "Deny"). Say what happened and what to do next.

## Accessibility floor

- WCAG AA: 4.5:1 for text, 3:1 for large text, icons and focus indicators.
- Visible focus on every control: 2px `--accent`, 2px offset (`ux.css`). A rule
  that removes the outline must draw another ring on the control or its wrapper.
- Every action reachable by keyboard on desktop; Escape closes overlays.
- Reduced motion honoured from the system and the app switch. Reduced
  transparency and higher contrast have CSS fallbacks.
- Text size setting works on every surface (desktop) and the system scale does
  (mobile).
- Status is text or icon plus colour.
- Live changes are announced (`status`, `alert`, polite live regions).

### Contrast

Status colours, accent text, `--accent-2`, code comments and numbers, and the
risk, eval and 304 pills are at least 4.5:1 in both themes. `tests/css.rs` checks
them. Do not use `--accent` for text (3.17 to 3.78 in dark).

All `--label-*` pairs pass in both themes (lowest 5.60 on a plain surface, 4.54 on
an `--active` wash). White on the accent
passes (5.12 dark, 6.11 light). Mobile generated colours are not measured.

## Do's and Don'ts

### Do

- **Do** use tokens for colour, type, radius, spacing and motion.
- **Do** pair every status colour with a word or icon.
- **Do** design empty, loading, error, waiting and disabled states.
- **Do** check light, dark, all three text sizes and keyboard only.
- **Do** ship desktop and mobile together for server-backed features.

### Don't

- **Don't** use `backdrop-filter` blur.
- **Don't** put a card inside a card.
- **Don't** show status by colour alone.
- **Don't** add a hex colour in component CSS or a `var()` that is not defined.
- **Don't** remove a focus outline without a replacement.
- **Don't** use em dashes or jargon in interface copy.
