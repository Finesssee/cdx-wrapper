# Runtime Notes

## Active Codex Runtime

The current Codex launch path is deliberately small:

- `cdx` and `cdxr` set normal-launch `CODEX_HOME` to the wrapper CLI home
  `~/.codex-cli`
- every wrapper-managed Codex child gets
  `-c 'cli_auth_credentials_store="file"'`
- a global lock serializes full `cdx` / `cdxr` TUI launches, `cdxlogin`, and
  auth-switching operations
- `cdx usage` may read fresh rate limits through Codex app-server while a TUI
  is active, but it must not launch a second full Codex TUI
- `cdx` and `cdxr` verify the selected account's current app-server plan before
  starting the TUI child; confirmed free-tier accounts are quarantined and not
  launched
- only `~/.codex-cli/auth.json` is swapped during account activation
- refreshed auth is written back only when the shared auth identity still
  matches the selected account

Desktop Codex.app keeps using `~/.codex`, including its own `auth.json`.
Wrapper CLI sessions, logs, cache, history, and active auth live under
`~/.codex-cli`. Non-secret context files (`config.toml`, `AGENTS.md`, `skills`)
and the bundled plugin cache (`plugins/cache/openai-bundled`) are linked from
`~/.codex` into `~/.codex-cli` when present, so the CLI still inherits normal
instructions, settings, and bundled tools without sharing desktop auth.
Desktop reauth does not refresh CLI account snapshots; run `cdx login` when the
CLI token expires or is revoked.

On Windows, non-secret context paths are copied into `~/.codex-cli` instead of
symlinked when the OS or user policy does not allow symlink creation. This keeps
the CLI wrapper usable without requiring Developer Mode or administrator shell
sessions.

`cdx app status` and `cdx app usage` inspect Codex.app state without activating
a wrapper account. `cdx app usage` copies `~/.codex/auth.json` into a temporary
`~/.codex-cli/tmp/` home, runs the bundled Codex.app app-server against that
copy, prints account and 5h/7d rate-limit data, then removes the temp home. It
must not write, swap, or refresh Desktop `~/.codex/auth.json`.

`cdx app use <account>` is the only Desktop-writing command. It treats Desktop
like native Codex CLI: one active account at a time in `~/.codex/auth.json`.
The command verifies the selected saved account's plan with the bundled
Codex.app app-server, backs up the existing Desktop auth as
`auth.json.cdx-bak-<timestamp>`, atomically copies the selected saved auth into
`~/.codex/auth.json`, and leaves `~/.codex-cli/auth.json` untouched. It also
repairs missing Desktop bundled Browser Use / Computer Use plugin cache and
config entries from `/Applications/Codex.app` when the mutable Desktop cache has
been pruned after an account or host-context switch.

On Windows, `cdx app status` probes the Microsoft Store install layout under
`%ProgramFiles%\WindowsApps\OpenAI.Codex_*\app`, plus common Electron-style
locations under `%LOCALAPPDATA%\Programs\Codex`,
`%LOCALAPPDATA%\OpenAI\Codex`, `%LOCALAPPDATA%\Codex`, and
`%ProgramFiles%\Codex`. It also detects running `Codex.exe` /
`codex.exe app-server` processes through PowerShell process inspection.
`cdx app usage` and `cdx app use` need a signed-in Desktop auth file and the
bundled Desktop `codex.exe` to run the app-server probe, so custom installs can
be wired with:

```powershell
$env:CDX_DESKTOP_APP = "C:\Path\To\Codex.exe"
$env:CDX_DESKTOP_CODEX = "C:\Path\To\resources\codex.exe"
$env:CDX_DESKTOP_PLUGIN_MARKETPLACE = "C:\Path\To\resources\plugins\openai-bundled"
```

## Pruned Legacy Runtime

The shared-auth runtime no longer builds or uses the old selector stack:

- no managed per-account `CODEX_HOME`; the wrapper uses one shared CLI
  `CODEX_HOME`
- no v2 round-robin selector cache
- no v2 cliproxy quota snapshot reader
- no v2 activity/process ledgers
- no session-account pin map for `cdxr`
- no stale runtime cleanup/session-name sync subsystem
- no compiled `codex-auth`, `codex-session`, `cdx-panel`, or `droid-account`
  Rust binaries

The remaining `codex-account` binary is an internal compatibility/control-plane
helper for install, migration, and account mutation commands exposed through
`cdx`. `cdx list`, `cdx active`, and `cdx use` are native so normal account
inspection and activation report the current shared-CLI model directly instead
of old quota/proxy wording.

The archived Bash/Python fallback bundle has been removed. Hidden legacy
commands now fail with a clear message instead of extracting or executing old
scripts.
