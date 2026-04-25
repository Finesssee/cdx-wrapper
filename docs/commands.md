# Command reference

The shell surface is organized as `cdx*` for Codex and `ddx*` for Droid.
Installed `cdx*` launchers are real executables generated from Rust — they
survive across shell re-sources and stay unlinked from any shell functions.

## Codex launchers

| command | behavior |
|---|---|
| `cdx` | select account → launch Codex with shared `~/.codex` |
| `cdx --account <account>` | launch Codex under that account directly |
| `cdx -- <codex args...>` | pass arguments through to native Codex |
| `cdxr` | select account → native `codex resume` |
| `cdxr --account <account> <session-id-or-thread-name>` | resume with that account |
| `cdxr <session-id-or-thread-name>` | resolve the target, then run native resume |
| `cdxresume <session-id>` | legacy alias for resume flow |
| `cdxsessions` | shared session list with thread names |
| `cdxlogin [--account <account>] [--browser\|--device]` | capture login in a temporary Codex home, save only `auth.json`, then activate it |
| `cdxactive` | print current active Codex account |
| `cdxtouched` | print most recently touched account |
| `cdxuse <account>` | explicit machine-wide active-account switch |
| `cdxlast` | show last account used |
| `cdxstatus <account>` | account health and probe summary |
| `cdxdoctor` | local health report (runtime helpers, janitor, MCP, auth) |
| `cdxaudit` | cross-account audit (`mcp_stale`, `runtime_health`, etc.) |
| `cdxfav <account> on\|off` | toggle favorite |
| `cdxpanel` | keyboard-driven account panel |
| `cdxp` | shorter alias for the panel |

## Quota / usage

| command | behavior |
|---|---|
| `cdxquota` | quota for the active account |
| `cdxquota <account>` | quota for a specific account |
| `cdxquota --all` | board for all accounts |
| `cdxusage` / `cdxu` | compact combined usage board |
| `cdxlive` / `aiusage` / `aiu` | live variant of the usage board |

Quota truth is cached; see [`docs/quota.md`](quota.md) for the full model.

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
| `cdxclone <src> <dst>` | duplicate an account to a new label |
| `cdxexport <account>` | write an archive of that account |
| `cdximport <archive>` | import an archive |
| `cdxaccount import-cliproxy --json` | dry-run import of `cli-proxy-plus` exports |
| `cdxaccount import-cliproxy --apply` | apply the safe `new`-only import |
| `cdxremove <account>` | delete a managed account |

## Non-interactive control plane (`codex-account`)

| subcommand | behavior |
|---|---|
| `doctor [--json]` | textual health report / structured output |
| `audit` | full audit (see `cdxaudit`) |
| `quota [--all] [--json]` | cached-or-live quota |
| `usage [--live]` | compact usage board |
| `mcp-status [--include-global] [--min-age-seconds N]` | local MCP classification |
| `cleanup` | reap stale MCP groups and runtime helpers |
| `sync-session-names [--refresh-bad]` | backfill thread names |
| `favorite <acct> [toggle\|on\|off]` | set favorite |
| `rename <acct> <label>` | set display label |
| `note <acct> <text>` | attach a note |
| `status <acct>` | single-account status |
| `pick` | interactive picker without launching |
| `repick-resume` | picker-first resume |
| `resume <account> [args]` | resume a specific account |
| `smart-resume [target]` | legacy control-plane smart-resume path |
| `shell <account>` | interactive shell under account identity |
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

## Panel key bindings

Inside `cdxpanel`:

- `?` — help overlay
- `u` — cached full breakdown for the selected account
- `g` — reload on-disk cache only
- `G` — live quota refresh
- `S` — cycle sort mode
- `w` — open the live AI usage board
- `R` — prompt for session id and resume on the selected account

## Repo layout

```
bin/codex-account         legacy Bash front door (still present as fallback)
bin/codex-auth            legacy auth probe
bin/codex-session         legacy session ops
bin/droid-account         legacy Droid launcher
bin/cdx-panel             legacy panel
scripts/install.sh        Unix bootstrap wrapper around `codex-account install`
scripts/install.ps1       native PowerShell bootstrap
scripts/launch-agent-helper.sh   macOS LaunchAgent helper
shell/cdx.zsh             thin Codex shell wrapper
shell/ddx.zsh             Droid shell aliases/functions
src/bin/codex-account.rs  Rust front door
src/bin/codex-auth.rs     Rust auth
src/bin/codex-session.rs  Rust session
src/bin/cdx-panel.rs      Rust panel
src/bin/droid-account.rs  Rust Droid launcher
```
