# Usage

`cdx-wrapper` no longer routes accounts by quota pressure. The current Codex
contract is intentionally simple:

- `cdx` selects an account, activates only that account's `auth.json`, and
  launches Codex.
- `cdxr` does the same thing, but prepends native `codex resume`.
- `cdxusage` reports structured Codex app-server rate limits and caches the
  result per account.

## `cdxusage`

`cdxusage` uses Codex app-server RPC for accurate rate-limit data. Active-account
usage still respects the launch lock when it must read the currently active CLI
home, but all-account and explicit-account usage probe temporary auth homes and
do not activate accounts into `~/.codex-cli/auth.json`.

```bash
cdxusage
cdxusage --json
```

Active-account behavior:

- uses the current `.active_account`
- runs real Codex app-server RPC with `cli_auth_credentials_store="file"`
- calls `account/read` and `account/rateLimits/read`
- prints Codex-style human output with remaining percentages and local reset
  times
- caches the structured snapshot in
  `~/.codex-accounts/<account>/.codex-usage.json`

If another wrapper-managed Codex process is active for the same account,
`cdxusage` skips activation and reads fresh app-server rate limits from the
already-active shared auth. If the lock belongs to a different account, it
prints the last cached snapshot when one exists, marks it stale, and otherwise
exits without switching auth.

All-account behavior:

```bash
cdxusage --all
cdxusage --all --json
```

- scans every usable saved account
- copies each account's `auth.json` into a private temp home
- reads app-server rate limits from that temp home
- never mutates `~/.codex-cli/auth.json`
- never holds the global launch/login lock
- updates each account's usage cache and quarantines accounts that have become
  free or whose auth is expired

Usage failures are non-fatal. They do not block `cdx` or `cdxr`, and usage is
never used to select an account. If structured RPC fails, `cdxusage` can still
fall back to native `/status` text so the command remains useful, but successful
structured RPC snapshots are marked with `source = "app_server_rpc"`.
