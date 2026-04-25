# Command reference

The shell surface is organized as `cdx*` for Codex and `ddx*` for Droid.
Installed `cdx*` launchers are real executables generated from Rust — they
survive across shell re-sources and stay unlinked from any shell functions.

## Codex launchers

| command | behavior |
|---|---|
| `cdx` | select account, activate only its `auth.json`, then launch Codex with shared `~/.codex` |
| `cdx --account <account>` | launch Codex under that account directly |
| `cdx -- <codex args...>` | pass arguments through to native Codex |
| `cdxr` | select account, activate it, then run native `codex resume` |
| `cdxr --account <account> <session-id-or-thread-name>` | resume with that account |
| `cdxr <session-id-or-thread-name>` | pass the target through to native resume |
| `cdxlogin [--account <account>] [--browser\|--device]` | capture login in a temporary Codex home, save only `auth.json`, then activate it |
| `cdxusage [--json]` | lock-protected active-account `/status` usage snapshot with per-account cache |

## Quota / usage

| command | behavior |
|---|---|
| `cdxusage` | active-account Codex `/status` usage snapshot |
| `cdxusage --json` | write the cached snapshot shape as JSON |

Usage is best-effort and cache-backed. It never selects accounts and never
blocks `cdx` / `cdxr` when status parsing fails.

## Auth lineage + probes

| command | behavior |
|---|---|
| `cdxauth probe --active` | lightweight `codex exec` probe on active |
| `cdxauth probe --all` | probe every managed account |
| `cdxauth probe --hot` | probe the inferred hot set |
| `cdxowner [account]` | machine-vs-owner lineage view |
| `cdxhot [--json]` | inferred hot set from last 7 days of local use |
| `cdxmirror [account]` | mirror auth into `~/.codex/auth.json` |
| `cdxbootstrap <archive>` | import a copied auth archive (marked `bootstrap_import`) |

See [`docs/accounts.md`](accounts.md) for identity, lane dedup, and auth
lineage semantics.

## Archive management

| command | behavior |
|---|---|
| `codex-account clone <src> <dst>` | duplicate an account to a new label |
| `codex-account export <account>` | write an archive of that account |
| `codex-account import <archive>` | import an archive |
| `codex-account import-cliproxy --json` | dry-run import of `cli-proxy-plus` exports |
| `codex-account import-cliproxy --apply` | apply the safe `new`-only import |
| `codex-account remove <account>` | delete a managed account |

## Non-interactive control plane (`codex-account`)

| subcommand | behavior |
|---|---|
| `migrate` | one-time auth-only import from legacy `~/.codex-cdx` |
| `list` | list stored Codex accounts |
| `active` | print current active Codex account |
| `use <account>` | activate an account by copying only its `auth.json` into `~/.codex/auth.json` |
| `doctor [--json]` | textual health report / structured output |
| `status <acct>` | single-account status |
| `pick` | interactive picker without launching |
| `install` / `uninstall` | shell-profile + launcher wiring |

## Droid surface

| command | behavior |
|---|---|
| `ddx` | launch Droid under the active Droid account |
| `ddxlogin` | log a new Droid account |
| `ddxuse <account>` | active Droid account override |
| `ddxactive` | print active Droid account |
| `ddxshell <account>` | interactive Droid account shell |
| `ddx resume` | picker-first Droid resume |
| `ddx resume <session-id>` | resume that specific session |
| `ddxr <session-id>` | smart Droid resume (pinned/active/cached) |
| `ddxsessions` | shared Droid sessions with pinned-account labels |
| `ddxusage` | Droid usage board |

See [`docs/droid.md`](droid.md) for the Droid-specific storage model.

## Repo layout

```
bin/                      legacy scripts copied only for fallback/debug paths
scripts/install.sh        Unix bootstrap wrapper around `codex-account install`
scripts/install.ps1       native PowerShell bootstrap
scripts/launch-agent-helper.sh   macOS LaunchAgent helper
shell/cdx.zsh             thin Codex shell wrapper
shell/ddx.zsh             Droid shell aliases/functions
src/bin/cdx.rs            serialized shared-home Codex launcher
src/bin/cdxr.rs           serialized shared-home Codex resume launcher
src/bin/cdxlogin.rs       temporary-home login capture
src/bin/cdxusage.rs       active-account status usage probe
src/bin/codex-account.rs  Rust front door
src/bin/codex-auth.rs     Rust auth
src/bin/codex-session.rs  Rust session
src/bin/cdx-panel.rs      Rust panel
src/bin/droid-account.rs  Rust Droid launcher
```
