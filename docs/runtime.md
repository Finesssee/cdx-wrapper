# Runtime Notes

## Active Codex Runtime

The current Codex launch path is deliberately small:

- `cdx` and `cdxr` never set normal-launch `CODEX_HOME`
- every wrapper-managed Codex child gets
  `-c 'cli_auth_credentials_store="file"'`
- a global lock serializes full `cdx` / `cdxr` TUI launches, `cdxlogin`, and
  auth-switching operations
- `cdx usage` may read fresh rate limits through Codex app-server while a TUI
  is active, but it must not launch a second full Codex TUI
- `cdx`, `cdxr`, and `cdxlogin` refuse to swap shared auth while the desktop
  Codex.app is running; close Codex.app first, or explicitly accept the risk
  with `CDX_ALLOW_DESKTOP_AUTH_SWAP=1`
- only `~/.codex/auth.json` is swapped during account activation
- refreshed auth is written back only when the shared auth identity still
  matches the selected account

Everything else under `~/.codex` stays shared: config, `AGENTS.md`, sessions,
skills, history, logs, cache, and temporary files.

## Pruned Legacy Runtime

The shared-auth runtime no longer builds or uses the old selector stack:

- no managed per-account `CODEX_HOME`
- no v2 round-robin selector cache
- no v2 cliproxy quota snapshot reader
- no v2 activity/process ledgers
- no session-account pin map for `cdxr`
- no compiled `codex-auth`, `codex-session`, `cdx-panel`, or `droid-account`
  Rust binaries

The remaining `codex-account` binary is an internal compatibility/control-plane
helper for install, migration, and simple account metadata commands exposed
through `cdx`.
