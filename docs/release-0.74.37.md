# Release 0.74.37 — Claude plan sign-in that works, self-managed gateway

## Fixed
- **Browser sign-in ended on "Anthropic shut down third-party claude.ai OAuth".**
  A provider named `claude-agent-sdk` could be saved with kind `anthropic`: the
  desktop picked the tabs by name and started the sign-in by kind. Such a
  provider (empty or loopback URL) is now read as `claude-agent-sdk`, saving the
  mismatch is refused, and the missing kinds are listed in Add provider.
- Old Claude sign-ins are never sent to the gateway; they are kept and marked
  "needs sign-in". A refused refresh says the sign-in is retired instead of
  "oauth token refresh failed", and failover moves on.
- **SDK errors** (not signed in, usage limit, billing, organisation not
  allowed) are returned as errors with a code, not as an empty or normal reply.
- **Environment:** the Claude CLI no longer inherits `ANTHROPIC_API_KEY`,
  `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL` or Bedrock/Vertex/Foundry
  settings.
- Desktop gateway status, token and import calls used wrong routes.
- "Prompt is too long" reaches failover as a context-length failure, other API
  400s as an invalid request, and 529 as overloaded. A server error is no
  longer read as a lost sign-in because of words in its text.
- A turn is sent to a revived gateway only when the first request got no HTTP
  response.
- An old Anthropic `default` key no longer hides the gateway accounts.
- Gateway status shows account emails and organisations to the admin only.

## Changed
- **SeraBot installs the gateway's dependencies itself** in a managed venv
  beside the database, from pinned versions. The host needs Python 3.12+ with
  `venv` (Debian: `python3-venv`) and access to the package index.
  `[claude_gateway] auto_install = false` or `python_bin` opts out and keeps
  the existing `server.py` and its `.venv`. With `auto_install` on, an existing
  install is used only when its `server.py` is this version's and its packages
  import.
- A host `ANTHROPIC_API_KEY` is ignored: add the key as an account.
- Connecting the server's own `claude` login is now admin-only.
- New sign-in sheet: one "Sign in with Claude" action, visible steps, a paste
  fallback; setup token and API key are secondary.
- Gateway models add Sonnet/Opus/Haiku 5.5; Sonnet 4.5 is no longer listed.

## Policy note
Anthropic's Agent SDK documentation limits offering claude.ai login or plan
limits in third-party products without approval. Check the current terms before
relying on a plan sign-in; an API key is the supported alternative.

## Verification note
Synthetic tests only. No live Claude account, real turn, server install or
visual check of the desktop sheet was run.
