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
- only `~/.codex/auth.json` is swapped during account activation
- refreshed auth is written back only when the shared auth identity still
  matches the selected account

Everything else under `~/.codex` stays shared: config, `AGENTS.md`, sessions,
skills, history, logs, cache, and temporary files.

## Legacy Runtime Helpers

Some older control-plane binaries and modules still exist for diagnostics,
maintenance, or migration compatibility:

- `codex-auth` for auth-health probes
- `codex-session` for session cleanup/name sync and MCP janitor commands
- `cdx-panel` as a legacy TUI
- legacy app-server/websocket bridge code for older control-plane workflows

These helpers are no longer part of the normal `cdx` / `cdxr` launch path.

## MCP Janitor

Wrapper-owned MCP cleanup is part of session maintenance.

- `codex-session mcp-status` and `codex-account mcp-status` show
  candidate/stale account-local `morph-mcp` groups that no longer have a live
  Codex ancestor.
- `codex-account cleanup` reaps them.

The old macOS LaunchAgent path is no longer installed by default. If you keep
the legacy `codex-session` binary around manually, the historical janitor
command was:

```text
codex-session cleanup-stale-mcp \
  --quiet --trigger-source periodic --require-consecutive-stale
```

Event logs used `~/.codex/log/mcp-janitor-events.jsonl`.
