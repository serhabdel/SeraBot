# Spec: LSP workspace on the desktop — rust-analyzer (0.75.0)

Status: **implemented (opt-in, desktop-only) in `0.75.0`** (`crates/serabot-desktop/src/lsp.rs`, `ui_custom_tools.rs`, `ui_projects.rs`, `creds.rs`). Opt-in per user (`UiPrefs.lsp_enabled`, off by default); widens the desktop-only exception only for local `rust-analyzer` stdio communication while keeping all edits gated through `/v1/projects/{slug}/files/{*path}`.

## Goal

Make coding in a SeraBot project feel like a real IDE: live diagnostics on
save, hover, go-to-definition, and rename — via rust-analyzer over stdio, from
the Windows desktop only.

## Why rust-analyzer

- Single static binary, no Node runtime (the ACP exception covers Node for
  claude-agent-acp only; LSP must not need it).
- rust-analyzer is the reference Rust LSP: `publishDiagnostics`, hover,
  definition, references, rename.

## Security design (the part that needs approval)

1. **Desktop only.** The server never spawns LSP. (0.66's relay moves model
   bytes only; this is separate.)
2. **One allowlisted binary.** `rust-analyzer` resolved from PATH or an
   owner-configured absolute path set in Settings; no other server binary is
   ever started. Version pinned/logged at start.
3. **One allowed folder per project.** The LSP root is exactly the project
   folder the user opened in the workspace; rust-analyzer gets
   `--root-uri`/`workspaceFolders` limited to it. No folder outside the
   server's projects inbox is ever passed.
4. **Capability restriction.** The client sends only: initialize,
   textDocument/didOpen, didChange, didSave, hover, definition, references,
   rename, and subscribes to publishDiagnostics. It never sends
   workspace/executeCommand, codeAction, completion with snippet execution, or
   any workspace/* write. rust-analyzer's own config is locked
   (`initializationOptions` with `checkOnSave` enabled, no cargo extra args
   that touch the network beyond the local toolchain).
5. **No credentials in the child env.** Cleared environment except PATH,
   HOME/USERPROFILE, CARGO_HOME/RUSTUP_HOME (needed for the toolchain),
   SystemRoot; never the session token or provider keys.
6. **Bounded I/O.** Message size caps, idle timeout (kill after N minutes
   without requests), one LSP process per open project, killed on project
   close/window close. All traffic is local stdio; nothing is sent off-box.
7. **Edits stay approval-gated.** Rename results render as a diff preview;
   applying touches files through the same contained project-file write path
   (0.74 `PUT /v1/projects/{slug}/files/{*path}`), never directly from LSP.
8. **Audit.** LSP start/stop and rename-apply events go to the audit log.

## Phases

- 0.75.0 (shipped, opt-in): desktop-only `LspClient` (`rust-analyzer` stdio client with cleared env and `ALLOWED_METHODS` allowlist), `didOpen`/`didChange` sync, live diagnostics merged into Problems, hover, go-to-definition, references, and rename preview applied strictly through `PUT /v1/projects/{slug}/files/{*path}`. Toggle under **Settings → Tools** (`UiPrefs.lsp_enabled`, off by default).

## Out of scope

Other languages' LSP servers (tsc, pyright, …) need Node/Python runtimes —
excluded by the product boundary unless separately approved. Multi-root
workspaces, remote LSP, LSP over the network relay: no.

## Verification plan

Synthetic LSP server fixture (fake stdio JSON-RPC server in `crates/serabot-desktop/src/lsp.rs` tests) verifies framing, path containment, hover/definition/references, rename preview, and capability allowlist; live `rust-analyzer` execution on the owner's Windows machine remains unverified until the owner enables it and tests against a scratch project.
