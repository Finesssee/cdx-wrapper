# Usage

`cdx-wrapper` no longer routes accounts by quota pressure. The current Codex
contract is intentionally simple:

- `cdx` selects an account, activates only that account's `auth.json`, and
  launches Codex.
- `cdxr` does the same thing, but prepends native `codex resume`.
- `cdxusage` reports the active account's structured Codex app-server rate
  limits and caches the result per account.

## `cdxusage`

`cdxusage` is lock-protected because account activation writes the same shared
CLI auth file used by interactive wrapper launches: `~/.codex-cli/auth.json`.

```bash
cdxusage
cdxusage --json
```

Behavior:

- uses the current `.active_account`
- acquires the same global lock as `cdx`, `cdxr`, and `cdxlogin`
- activates the account auth into `~/.codex-cli/auth.json`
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

Usage failures are non-fatal. They do not block `cdx` or `cdxr`, and usage is
never used to select an account. If structured RPC fails, `cdxusage` can still
fall back to native `/status` text so the command remains useful, but successful
structured RPC snapshots are marked with `source = "app_server_rpc"`.
