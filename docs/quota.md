# Usage

`cdx-wrapper` no longer routes accounts by quota pressure. The current Codex
contract is intentionally simple:

- `cdx` selects an account, activates only that account's `auth.json`, and
  launches Codex.
- `cdxr` does the same thing, but prepends native `codex resume`.
- `cdxusage` reports the active account's `/status` output as best-effort
  cached data.

## `cdxusage`

`cdxusage` is lock-protected because reading status requires activating the
same shared `~/.codex/auth.json` used by interactive launches.

```bash
cdxusage
cdxusage --json
```

Behavior:

- uses the current `.active_account`
- acquires the same global lock as `cdx`, `cdxr`, and `cdxlogin`
- activates the account auth into `~/.codex/auth.json`
- runs real Codex with `cli_auth_credentials_store="file"`
- caches the parsed summary in
  `~/.codex-accounts/<account>/.codex-usage.json`

If another wrapper-managed Codex process is active, `cdxusage` prints the last
cached snapshot when one exists and otherwise exits without switching auth.

Usage failures are non-fatal. They do not block `cdx` or `cdxr`, and usage is
never used to select an account.
