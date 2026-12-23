# Upstream

- Source: https://github.com/pbakaus/impeccable
- Revision: `bf2be0d5187b1779a2596b2237682f244050baff`
- Skill version: 4.13.20
- Licence: Apache-2.0 (`LICENSE`, `NOTICE.md` in this folder)

## Copied

`.claude/skills/impeccable/**` and `.claude/agents/impeccable-*.md`, unchanged.
Added here: `LICENSE`, `NOTICE.md`, this file, `scripts/.gitignore`, `scripts/.gitattributes`.

## Not installed

No edit hook is installed: upstream's `.claude/settings.json` was not copied.
The engine binary was never downloaded. `scripts/impeccable` and `impeccable.cmd`
download it from GitHub releases on first run, and nobody has approved that.
Do not run them, or `npx impeccable`, without the owner's approval. The skill
says what to do then: read `PRODUCT.md` and `DESIGN.md` directly.

## Refresh

1. Clone the source somewhere outside the repo and read the diff from the revision above.
2. Read every changed script and agent before copying.
3. Replace the two copied paths, keep the added files, and update the revision and version here.
