# Command reference

The shell surface is organized around `cdx*` for Codex.
Installed launchers are generated from Rust and point at stable binary copies
under `~/.local/share/cdx-wrapper/bin` by default. They survive across shell
re-sources, stay unlinked from any shell functions, and do not depend on the
repo `target/` directory remaining present after install.

## Codex launchers

| command | behavior |
|---|---|
| `cdx` | select a usable account, activate only its `auth.json`, verify the current paid plan, then launch Codex with wrapper CLI home `~/.codex-cli` |
| `cdx --account <account>` | launch Codex under that account directly |
| `cdx -- <codex args...>` | pass arguments through to native Codex |
| `cdx login` | choose native browser, native device-code, or manual callback login; derive the account label from Codex identity, verify the plan, reject free/unknown plans, and activate only paid accounts |
| `cdx login --bulk` | keep logging into more accounts in one interactive run; each account label is auto-derived from the logged-in Codex identity |
| `cdx login --browser\|--device` | skip the menu and use the explicit native login mode |
| `cdx login --manual-callback` | fallback browser flow: print auth URL, let you paste the final callback URL, then save/activate `auth.json`; alias: `--fallback-url` |
| `cdx login --account <account>` | override the auto-derived account label |
| `cdx status [--json]` | non-mutating snapshot of CLI active account, Desktop active account, Codex config, account counts, lock state, and key paths |
| `cdx config guard [--json] [--check]` | enforce file auth, `gpt-5.5`, medium reasoning, fast mode off, fast opt-out, and clear Desktop service-tier overrides |
| `cdx usage [--json]` | active-account structured usage snapshot with per-account cache |
| `cdx usage --all [--json]` | check every usable account through isolated temp auth homes, downgrade newly free subscriptions to quarantine, and print 5h/7d limits in local time |
| `cdx health --all [--json]` | check every usable account, flag exhausted/error/quarantined accounts, and suggest the best next account |
| `cdx explain <account> [--json]` | show one account's identity/workspace metadata and live 5h/7d usage when launchable |
| `cdx <subcommand> --help` | focused help and copy-pasteable examples for that subcommand |
| `cdxr` | select a usable account, activate it, verify the current paid plan, then run native `codex resume` |
| `cdxr --account <account> <session-id-or-thread-name>` | resume with that account |
| `cdxr <session-id-or-thread-name>` | pass the target through to native resume |
| `cdxlogin` / `cdxusage` | compatibility aliases for `cdx login` and `cdx usage` |

## Quota / usage

| command | behavior |
|---|---|
| `cdx usage` | active-account Codex app-server rate-limit snapshot with Codex-style percent-left output |
| `cdx usage --json` | write the structured snapshot shape as JSON |
| `cdx usage --all` | sweep all usable accounts, quarantine newly free subscriptions, and print a local-time 5h/7d table |
| `cdx usage --all --json` | write the all-account usage report as JSON |
| `cdx health --all` | print health rows plus the best next account by the lower of 5h/7d remaining; newly free subscriptions are reported as not usable |
| `cdx app status` | show whether Codex.app, its bundled app-server, Desktop auth, and the control socket are present |
| `cdx app usage` | copy Desktop `~/.codex/auth.json` into a temporary home and read Desktop-account app-server usage without writing back |
| `cdx app use <account>` | copy one saved usable `cdx` account into Desktop `~/.codex/auth.json` after plan verification |

Usage prefers Codex app-server RPC (`account/read` and
`account/rateLimits/read`) and falls back to `/status` text only if structured
RPC fails. It never selects accounts and never blocks `cdx` / `cdxr` when usage
probing fails. When a live `cdx` session already holds the lock for the same
account, `cdx usage` reads fresh app-server limits from the active wrapper CLI auth
instead of returning stale cache.
`cdx usage --all` and explicit account usage do not take the global launch lock
and do not activate saved accounts into `~/.codex-cli/auth.json`; each account is
probed through a private temporary `CODEX_HOME`.

Do not launch a second full `cdx` / `cdxr` TUI to check usage. The wrapper
blocks that path because a second interactive Codex process can perturb shared
`~/.codex-cli` runtime state. Use `cdx usage` outside Codex or `/status` inside the
running Codex session.

`cdx app usage` is separate from wrapper-account usage. It reports the account
currently saved in Codex.app's `~/.codex/auth.json` by probing a temporary copy,
so it does not swap the Desktop account and does not require restarting
Codex.app. Live Desktop proxy attach is available only if Codex.app starts an
`app-server-control.sock`; the current Desktop build runs the app-server through
private stdio, so `cdx app` uses the temp snapshot path.

`cdx app use <account>` is the explicit bridge from saved CLI accounts to
Desktop. It verifies the saved account with the bundled Codex.app app-server,
backs up the previous Desktop `auth.json`, then atomically writes the selected
account into `~/.codex/auth.json`. It does not change the active CLI account in
`~/.codex-cli/auth.json`. It also checks the Desktop bundled plugin cache for
Browser Use and Computer Use and repairs missing cache/config entries from the
installed Codex.app bundle before returning.

On Windows, `cdx app status` probes the Microsoft Store Codex layout under
`C:\Program Files\WindowsApps\OpenAI.Codex_*\app`, common Electron-style
install paths, and running `Codex.exe` processes. `cdx app usage` and
`cdx app use` require signed-in Desktop auth plus the Desktop bundle's
`codex.exe`; use `CDX_DESKTOP_APP`, `CDX_DESKTOP_CODEX`, and
`CDX_DESKTOP_PLUGIN_MARKETPLACE` for custom installs.

## Agent-friendly CLI behavior

- Start automation with `cdx status --json` when an agent needs one quick,
  non-mutating snapshot before deciding whether to switch accounts, refresh
  usage, or restart Codex.app.
- `cdx` and `cdxr` force `model="gpt-5.5"`, `service_tier="flex"`,
  `features.fast_mode=false`, and `notice.fast_default_opt_out=true` on
  wrapper-managed Codex launches. Fast model arguments such as
  `gpt-5.5-fast` are stripped before launch.
- Run `cdx config guard` after Codex updates or config edits. It repairs the
  shared config used by both wrapper CLI and Codex.app, and clears Codex.app
  persisted service-tier overrides without writing Desktop-unsupported `flex`
  into Desktop-readable state.
- Use `cdx health --all --json` when automation needs the next account
  suggestion or wants to warn about exhausted 5h/7d windows.
- Every primary entry point supports `--help`: `cdx`, `cdx login`,
  `cdx status`, `cdx usage`, and `cdxr`.
- Help output is layered and includes examples instead of dumping the whole
  manual on every command.
- Noninteractive runs should pass `--account <account>` or `CDX_ACCOUNT`.
  If multiple accounts exist and stdin is not a terminal, `cdx` and `cdxr`
  fail immediately with the available account names and an example invocation.
- Explicit bad account names fail immediately instead of falling through to an
  interactive picker or marker account.
- `cdx usage` accepts only documented flags, so typos fail fast instead of
  silently changing output.
- `cdx explain <account>` is the fastest way to inspect a suspicious account
  without manually reading metadata files.

## Legacy import

`cdx migrate` is the supported migration path. It imports only `auth.json`
files from older wrapper storage, reconciles the current shared
`~/.codex-cli/auth.json`, and leaves legacy sessions/config/cache/log/sqlite state
untouched. The old Bash/Python script bundle has been removed from the repo;
hidden compatibility commands now fail instead of falling back to archived
scripts.

See [`docs/accounts.md`](accounts.md) for identity and auth-file storage
semantics.

## Account and install commands

| command | behavior |
|---|---|
| `cdx migrate` | one-time auth-only import from legacy `~/.codex-cdx` |
| `cdx list [--json] [--all]` | native account list with account, email, plan, state, and active/touched markers; `--all` includes quarantined/free/auth-expired/imported saved accounts |
| `cdx active [--json]` | native active-account printout; JSON returns the same row shape as `cdx list --json` when metadata exists |
| `cdx use <account> [--json]` | natively activate a usable account by copying only its `auth.json` into `~/.codex-cli/auth.json`; quarantined/free/imported rows are refused |
| `cdx explain <account> [--json]` | inspect account metadata, duplicate-email context, and live usage for one account |
| `cdx doctor [--json] [--deep]` | textual health report / structured output, including quarantined/auth-expired account count, friendly invalid-auth errors, and optional Codex Desktop readiness/usage checks |
| `cdx install` / `cdx uninstall` | shell-profile + launcher wiring |

## Repo layout

```
scripts/install.sh        Unix bootstrap wrapper around the internal installer
scripts/install.ps1       native PowerShell bootstrap
scripts/launch-agent-helper.sh   macOS LaunchAgent helper
src/bin/cdx.rs            serialized shared-CLI-home launcher and account front door
src/bin/cdxr.rs           serialized shared-CLI-home Codex resume launcher
src/bin/cdxlogin.rs       temporary-home login capture
src/bin/cdxusage.rs       active-account structured usage probe
src/bin/codex-account.rs  internal install/migration/admin helper
```
