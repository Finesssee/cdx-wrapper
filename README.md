# cdx-wrapper

Local Codex CLI account wrapper for switching ChatGPT-backed Codex identities without constant browser login churn.

## Quickstart

Requirements: Rust 1.87+ (`edition = "2024"`), `codex` on `PATH`, and either `bash`/`zsh` (macOS/Linux) or native PowerShell (Windows).

```bash
git clone https://github.com/Finesssee/cdx-wrapper ~/cdx-wrapper
cd ~/cdx-wrapper
cargo build --release --bin codex-account --bin codex-auth --bin codex-session --bin cdx-panel --bin droid-account
./scripts/install.sh          # or ./scripts/install.ps1 on Windows
source ~/.zshrc               # or ~/.bashrc, or `. $PROFILE` on PowerShell

cdxlogin                      # log a new Codex account into the wrapper
cdx                           # account picker → launch Codex under the selected account
cdxr weekly-review            # smart-resume: pinned account → healthy active → cached → picker
cdxpanel                      # full keyboard-driven account panel
```

Deeper docs:

- [`docs/architecture.md`](docs/architecture.md) — how the Rust binaries and legacy Bash fallback fit together
- [`docs/legacy.md`](docs/legacy.md) — legacy `bin/*` scripts and their Rust replacements
- [`CONTRIBUTING.md`](CONTRIBUTING.md) — dev setup, testing, PR checklist
- [`CHANGELOG.md`](CHANGELOG.md) — user-facing change history

## Overview

This repo currently provides:

- `bin/codex-account`
- `bin/codex-auth`
- `bin/codex-session`
- `bin/droid-account`
- `bin/cdx-panel`
- `shell/cdx.zsh`
- `shell/ddx.zsh`

Rust rewrite status:

- the pure-Rust migration has started under `Cargo.toml` and `src/`
- `codex-auth` now has a real Rust port in `src/bin/codex-auth.rs`
- `codex-session` now has a real Rust port in `src/bin/codex-session.rs`
- `cdx-panel` now has a real Rust port in `src/bin/cdx-panel.rs`
- `codex-account` is now growing into a real Rust front door in `src/bin/codex-account.rs`
- `droid-account` is now a real Rust launcher in `src/bin/droid-account.rs`
- Rust-generated shell init now exists for:
  - `cargo run --bin codex-account -- shell-init zsh|bash|powershell`
  - `cargo run --bin droid-account -- shell-init zsh|bash|powershell`
- the current installer now builds and links the Rust `codex-account`, `codex-auth`, `codex-session`, `cdx-panel`, and `droid-account` binaries when Cargo is available
- the Rust `codex-account` binary now also owns non-interactive control-plane commands like `doctor`, `audit`, `quota`, `usage`, `mcp-status`, `cleanup`, `sync-session-names`, `favorite`, `rename`, `note`, and `status`
- the Rust `codex-account` binary now also owns install/uninstall, raw account exec, `pick`, `repick-resume`, `resume`, `smart-resume`, and `shell`
- the Rust `droid-account` binary now owns the Droid launcher surface, including account exec, resume flows, sessions, login, shell, sharing, clone, remove, and logout
- the Rust `codex-account` binary still falls back to the legacy script for a smaller remaining set of archive-management commands such as `clone`, `export`, `import`, `remove`, and `logout`, but the interactive `cdx` front door no longer does
- the checked-in Bash/Python runtime still exists for fallback today; the repo is not at full Rust cutover yet

The design goal is:

- keep only `auth.json` per account
- share the rest of the Codex state globally under `~/.codex`
- track `active` and `touched` accounts separately
- make the shell commands easy to remember with the `cdx*` family

Main commands:

```bash
cdx
cdx fin
cdx resume
cdx resume weekly-review
cdxquota
cdxquota fin
cdxquota --all
cdxauth probe --active
cdxauth probe --all
cdxmirror
cdxhot --json
cdxowner pweter
cdxbootstrap ./cdx-pweter.tar.gz
cdxaccount mcp-status
cdxaccount mcp-status --include-global --min-age-seconds 60
cdxaccount cleanup
cdxpanel
cdxr
cdxr fin
cdxr weekly-review
cdxr 019cd363-17bd-74c3-b7da-7cf6df4cbcd3
cdxresume 019cd363-17bd-74c3-b7da-7cf6df4cbcd3
cdxsessions
cdxp
cdxlogin
cdxactive
cdxtouched
cdxstatus fin
cdxdoctor
cdxaudit
cdxfav fin on
cdxclone fin fin-backup
cdxexport fin
cdximport ./cdx-fin.tar.gz
cdxaccount import-cliproxy --json
cdxaccount import-cliproxy --apply
cdxremove fin-backup
cdxlast
cdxaccount doctor
ddx
ddxlogin
ddxuse alt
ddxactive
ddxshell alt
ddx resume
ddx resume 0927d392-f965-4bda-9856-870dd26c7021
ddxr 0927d392-f965-4bda-9856-870dd26c7021
ddxsessions
ddxusage
```

Repo layout:

- `bin/codex-account`: main wrapper
- `bin/codex-auth`: real auth-health probing and base-home auth mirror
- `bin/codex-session`: session pins, session-name sync, rollout cleanup, post-run queue worker
- `bin/droid-account`: Droid account wrapper
- `bin/cdx-panel`: keyboard-driven account control panel
- `scripts/install.sh`: Unix bootstrap wrapper around `codex-account install`
- `scripts/install.ps1`: native PowerShell bootstrap wrapper around `codex-account install`
- `scripts/launch-agent-helper.sh`: macOS LaunchAgent helper for periodic background maintenance
- `shell/cdx.zsh`: thin Codex shell wrapper for plain `codex`
- `shell/ddx.zsh`: Droid shell aliases/functions

Current machine paths:

- shared Codex state: `~/.codex`
- per-account auth roots: `~/.codex-accounts`
- per-account Droid roots: `~/.droid-accounts`
- v2 launchers also respect `CODEX_ACCOUNT_ROOT`; on shared multi-user setups, if local `~/.codex-accounts` is missing but a readable shared store exists, the launcher can fall back to that shared account root while keeping the current user's own `~/.codex` as the active auth/session home.

Shell support:

- `shell/cdx.zsh` is intentionally thin now: it only wraps plain `codex`, while the `cdx*` helper surface is installed as real launchers in your bin dir.
- `shell/ddx.zsh` is still sourced from `cdx.zsh`, so one shell block enables both wrappers.
- `codex-account install` now owns shell-profile wiring directly and supports `bash`, `zsh`, and native PowerShell.
- `scripts/install.sh` auto-detects `~/.zshrc` or `~/.bashrc`, and `scripts/install.ps1` bootstraps the same install flow for PowerShell.
- Installed `cdx*` launchers are now generated from Rust instead of relying on shell helper functions or symlinking the repo Bash scripts, so they travel better across machines and do not get stuck behind stale in-memory shell functions.
- You can override installer targets with `--shell`, `--bin-dir`, `--profile`, and `--no-profile`, or with env vars such as `CDX_WRAPPER_BIN_DIR` and `CDX_WRAPPER_RC_FILE`.
- On macOS, install also wires a periodic `cdx-wrapper.mcp-janitor` LaunchAgent unless you set `CDX_WRAPPER_DISABLE_MCP_JANITOR=1`.
- If you need a custom LaunchAgent PATH, set `CDX_WRAPPER_LAUNCH_AGENT_PATH` before running `scripts/install.sh`.

Install locally:

```bash
chmod +x ~/cdx-wrapper/scripts/install.sh
~/cdx-wrapper/scripts/install.sh
source ~/.zshrc   # or ~/.bashrc depending on your shell
```

Install on PowerShell:

```powershell
Set-ExecutionPolicy -Scope Process Bypass
~/cdx-wrapper/scripts/install.ps1
. $PROFILE
```

Rust front-door install path:

```bash
cargo build --release --bin codex-account --bin codex-auth --bin codex-session --bin cdx-panel --bin droid-account
~/cdx-wrapper/target/release/codex-account install
source ~/.zshrc   # or ~/.bashrc depending on your shell
```

Explicit installer flags:

```bash
codex-account install --shell zsh --bin-dir ~/.local/bin --profile ~/.zshrc
codex-account install --shell powershell --bin-dir ~/bin --profile ~/Documents/PowerShell/Microsoft.PowerShell_profile.ps1
codex-account install --bin-dir ~/.local/bin --no-profile
codex-account uninstall --bin-dir ~/.local/bin --profile ~/.zshrc
```

Move it to a VPS:

1. Copy the repo:

```bash
rsync -av ~/cdx-wrapper user@your-vps:~/cdx-wrapper
```

2. Copy the shared Codex state and account auth store if you want the same setup there:

```bash
rsync -av ~/.codex user@your-vps:~/.codex
rsync -av ~/.codex-accounts user@your-vps:~/.codex-accounts
```

3. SSH into the VPS and install the wrapper:

```bash
ssh user@your-vps
chmod +x ~/cdx-wrapper/scripts/install.sh
~/cdx-wrapper/scripts/install.sh
source ~/.zshrc   # or ~/.bashrc depending on your shell
```

4. Verify it:

```bash
cdxdoctor
cdxaudit
cdx
```

Notes:

- `scripts/install.sh` links the Rust binaries plus generated `cdx*` helper launchers into your bin dir, so the wrapper commands live as real executables instead of shell functions.
- The machine-specific pieces are the shell rc file and bin dir, which `scripts/install.sh` now detects or lets you override.
- Codex quota is explicit now: set `CODEX_QUOTA_TOOL` for `cdxquota` / `codex-account quota`, and set `CODEX_USAGE_CACHE_FILE` if you want cached quota-aware picker and panel state.
- Split `cli-proxy-plus` autodetect now lives in the Rust wrapper itself instead of shell init, so the installed `cdx*` launchers can find quota and usage tooling even when the current shell was never re-sourced.
- Codex usage boards are explicit too: set `AI_USAGE_TOOL` for `cdxusage` / `aiusage`, and `AI_USAGE_LIVE_TOOL` for `cdxlive` / `aiu`.
- Droid usage is explicit too: set `DROID_USAGE_TOOL` for `ddxusage`, `DROID_USAGE_CACHE_FILE` for Droid audit/picker quota snapshots, and `DROID_USAGE_LIVE_TOOL` if you want `ddxlive`. `AI_USAGE_LIVE_TOOL` is still accepted as a fallback for `ddxlive` if you already use it.
- `cdxuse <account>` is the explicit "make this the global active Codex account" switch. `cdxr` and other wrapped launches already update the active account when they repick or auto-pick, but `cdxuse` gives you a simple machine-wide override without needing to launch or resume anything.
- Plain `codex resume ...` stays native now. The quota-aware account picker lives on `cdxr`, `cdxresume`, and explicit wrapper picker commands like `codex-account repick-resume`.
- `ddxuse <account>` is the matching Droid override. Plain `droid` in a wrapped shell follows the active Droid account in the same way plain `codex` follows the active Codex account.
- `cdx-wrapper` is entitlement-aware now. A saved Codex auth stays keyed by the real account identity, where identity now prefers a stable Codex `user_id` from token claims, then falls back to explicit saved identity, then email, and only finally to `account_id` when nothing better exists. That avoids collapsing distinct team seats that happen to reuse one shared backend `account_id`.
- A fresh `cdxlogin` now refreshes the same saved auth for that identity instead of inventing a new zombie copy just because the currently visible lane changed. Same-lane refresh replaces stale auth; different visible lanes are preserved together in metadata instead of flattening one over the other.
- `codex-account import-cliproxy` lets `cdx-wrapper` reconcile Codex auth exports from both `~/cli-proxy-plus/auths` and `~/.cli-proxy-api`. The current safe slice only imports rows classified as `new`; rows already managed by `cdx` are reported as `managed`, and suspicious overlaps are reported as `conflict` or `stale` instead of being auto-merged.
- Normal `cdx` / `cdxr` startup also reconciles same-identity alternate lane tokens from `cli-proxy-plus` exports and `auths/codex-snapshots`. When a managed account already exists and a foreign token proves a different paid lane for that same identity, `cdx-wrapper` materializes a sibling saved root so the lane becomes directly pickable and smart-resume can target it.
- That same safe `new`-only import now runs automatically before normal account-facing `cdx` commands, so fresh Codex exports dropped into `~/cli-proxy-plus/auths` become available in `cdx`/`cdxr` without a manual import step. Set `CODEX_AUTO_IMPORT_CLIPROXY=0` if you need to disable that behavior temporarily.
- Visible wrapper account surfaces are deduped by identity, workspace, and lane now. If stale filesystem roots exist for the same saved identity and the same normalized lane, the picker, `cdxaccount list`, panel rows, and smart-resume collapse them down to one best representative root. If the same identity really does have multiple same-tier seats in different workspaces, those rows stay separate and render with workspace-aware labels like `name [team @ Personal]`.
- Picker quota states are stricter now: `OK` / `WARN` / `STOP` / `FREE` still mean live cached quota truth, but `SAVED` means the lane is preserved on disk without live quota proof yet. `SAVED` rows stay visible for manual choice, but smart-resume will not treat them like healthy live capacity.
- Cache evidence is explicit now too. Strong matches from a real lane-aware cache row count as `live_verified`, legacy WHAM-backed live rows count as `fallback_verified`, weaker email-only cache matches count as `weak_cached`, and rows with no live quota proof stay `saved_only`.
- The compact picker keeps the UI small by surfacing only lightweight evidence tags: `fb` means a fallback-verified live row, and `weak` means the cache match was weak enough that `cdxr` will not auto-pick it even though you can still choose it manually.
- `aiu` and VMC fan those preserved entitlements back out into separate tracking rows like `name [plus]` and `name [team]`. The wrapper itself still switches auth/accounts, not fake per-lane shell identities.
- `codex app-server` is wrapped now too. When an active Codex account is selected, plain `codex app-server ...` launches under that account instead of bypassing the wrapper.
- Wrapper-owned app-server caches live under `$CODEX_APP_SERVER_CACHE_DIR` when set, or `~/.cache/codex-account-tracking/app-server` by default. Probe snapshots seed lane and rate-limit truth, and instance ledgers capture recent app-server activity for `aiu` and VMC.
- Native `cdx` / `cdxr` selection is app-server-first now. Fresh probe truth can override stale saved lane metadata during discovery, bounded preselection probe refreshes keep missing or stale app-server snapshots from lingering too long, live app-server plan truth can reject `free` lanes before launch, and runtime scoring now treats app-server load as the dominant live pressure signal instead of a late tiebreaker.
- Wrapped app-server websocket listeners are bridged through the selected account too. `ws://127.0.0.1:PORT` works out of the box, and `--ws-auth capability-token --ws-token-file ...` is supported for guarded listeners. The wrapper currently rejects `--ws-auth signed-bearer-token` instead of pretending to support it.
- The websocket bridge keeps the upstream Codex child on `stdio://` internally, hides wrapper-owned sideband account/rate-limit/thread-list requests from clients, and seeds per-connection ledgers after `initialize` so `aiu` and VMC can track app-server usage without waiting for the client to ask for account state itself.
- Account sessions now use a shared dev-environment layer from the real home: interactive account shells use a tiny wrapper around the host shell (`zsh` on macOS, `bash` fallback elsewhere) so they still source the real shell config but restore account-local history, `XDG_CONFIG_HOME` and `GH_CONFIG_DIR` point at the real `~/.config`, and real-home `.ssh`, `.npmrc`, and `.acpx` are shared only if they actually exist. `REAL_HOME` is also exported to the real machine home so agents can safely target paths like `$REAL_HOME/Desktop/...` while `HOME` stays account-local. Codex auth and `.codex` state still stay account-local under `~/.codex-accounts/<account>`.
- Wrapped Codex launches now also scrub host-level OpenAI provider overrides like `OPENAI_API_KEY` and `OPENAI_BASE_URL` before spawning `codex`, so a machine-global `/etc/environment` or shell export cannot silently hijack `cdx` into a dead localhost proxy or the wrong provider mode. If you intentionally want `cdx` to honor those variables for a custom proxy/provider setup, launch it with `CDX_PRESERVE_PROVIDER_ENV=1`.
- Old account-local shell/config files are intentionally left in place as backups when the wrapper switches a path over to the shared model. They are no longer the active source of truth once the shared env layer is in effect.
- If copied auth tokens are rejected on the VPS, just re-run `cdxlogin` there for the affected accounts.
- Panel state is richer now: favorites, filter, active badge, touched badge, quota colors, quota-aware sorting, and a help overlay on `?`.
- Quota is now wired into the wrapper: use `cdxquota`, `codex-account quota`, or use the panel's inline `quota / 5h / 5h reset / 7d / 7d reset` columns. Press `u` for the selected account's cached full breakdown, `g` to reload the on-disk cache only, `G` for a live quota refresh, and `S` to cycle sort mode.
- Cached quota matching is source-account aware now. When a live quota row changes lane but still belongs to the same saved root, the picker and cached summary prefer that `source_account` match over stale metadata, so imported roots like `hp9wp` and `watts` can show `FREE` from live cache truth instead of staying stuck on an older remembered `plus` lane.
- The quota-aware picker now hides `FREE` rows when there are paid/team rows available, so `cdx`/`cdxr` stay focused on accounts you can actually spend. If every visible account is free, those rows still show up instead of disappearing entirely.
- Session naming is less cursed now: new wrapper-launched Codex sessions get backfilled automatically after Codex exits, and `codex-account sessions` / resume target resolution also backfill missing names from your real Codex history. Stable human-readable names are written into `~/.codex/session_index.jsonl`, so native `codex resume --all` benefits too. `codex-account sessions` layers dynamic badges like `active`, `stale`, `old`, and `greeting-only` on top for display, while the saved thread name stays clean. Labels use a cleaner custom scheme instead of raw `hi`/`hello` garbage, and `codex-account sync-session-names --refresh-bad` is intentionally conservative: it rewrites only explicit junk or fallback labels such as `hi`, `ok`, `greeting-only · session ...`, `session ...`, `<turn_aborted> ...`, or loader-noise placeholders, and leaves rough/manual human labels alone.
- The compact combined board is wired in too: use `cdxusage`, `cdxu`, `cdxlive`, `aiusage`, `aiu`, or `codex-account usage [--live]`. The board now shows snapshot age, per-account 5h/7d deltas since the previous cache snapshot, and a tiny transition strip when an account flips to `STOP`, hits `LOW`, or clears back out. Inside the panel, press `w` to open the live AI usage board without leaving the `cdx` flow.
- Auth truth has its own tool now: use `cdxauth probe --active`, `cdxauth probe --all`, `cdxauth probe --hot`, or `codex-auth summary --all --json`. This runs a real lightweight `codex exec` probe and classifies accounts as `healthy`, `refresh_token_reused`, `usage_limited`, `expired_or_unauthorized`, or `stale_unknown`, instead of trusting `login status` alone.
- Auth lineage is machine-aware now. Account metadata tracks `owner_machine`, whether auth was created by a fresh local login or a bootstrap import, last local use, and token lineage fingerprints. `cdxowner [account]` shows the current machine-vs-owner view, and `cdxhot` shows the inferred hot set from the last 7 days of local use.
- `cdxbootstrap <archive>` is the explicit copied-auth path. Imported accounts are marked as `bootstrap_import` on the current machine, not “fresh here”. Use `cdxlogin` on a machine to make an account truly fresh there.
- `cdxmirror [account]` mirrors one chosen account's auth into `~/.codex/auth.json` so raw `/usr/bin/codex` can follow the same identity. This is a convenience path only; per-account wrapper auth remains the primary source of truth, and mirror now warns when you are copying shared-lineage or non-fresh auth.
- Session history is still shared globally in the current design, so the panel calls that out as `sessions: shared`.
- Session auth can now be pinned independently from the machine-wide active account. `cdxr <session-id-or-thread-name>` first checks whether that session already has a saved account pin; if it does, it resumes on that pinned account immediately. If not, it falls back to the current active account when healthy, and only then to the quota-aware picker. After a resume or normal wrapped Codex run exits, the latest touched session is auto-pinned back to the account that ran it, so future resumes keep following the same auth choice.
- Wrapped Codex post-run housekeeping is now queued behind a single background worker instead of running synchronously in the foreground. That keeps normal `codex`/`cdxr` responses fast without letting overlapping session-sync jobs pile up and race on shared state files.
- Wrapped Codex launches now also normalize shared rollout paths back to the global `~/.codex/sessions/...` root before and after launch. That keeps the shared state DB from accumulating account-local symlink paths and cuts down on slow native resume read-repair churn.
- Wrapped Codex launches now also scan for stale shared `arg0` helper runtimes before spawning a fresh `codex` process. This catches the recurring `Failed to apply patch` / `os error 2` failure mode where an older still-running session kept `PATH` entries pointing at deleted helper targets from an old Codex install under `/usr/lib/node_modules/@openai/codex/...`.
- Wrapper-owned MCP cleanup is now part of session maintenance too. `codex-session mcp-status` or `codex-account mcp-status` shows candidate/stale account-local `morph-mcp` groups that no longer have a live Codex ancestor, `codex-account cleanup` reaps them, and wrapped launches run the same cleanup pass automatically before starting a new Codex process.
- `codex-account cleanup` now also kills stale Codex runtime trees whose `PATH` still references broken shared `~/.codex/tmp/arg0/codex-arg0*` helper dirs or the deleted legacy `/usr/lib/node_modules/@openai/codex` install path, then prunes broken helper dirs that are no longer referenced by any live process.
- The deeper MCP lifecycle layer is Morph-first but generic internally: `codex-session mcp-report --json --all-states` classifies managed local MCP groups as `active`, `candidate_stale`, `stale`, `global_manual`, or `unsafe_group`, tracks unmanaged local command-backed MCP servers from your Codex config, and writes janitor state under `~/.codex/cache/mcp-janitor-state.json`.
- A periodic macOS janitor now exists too. `scripts/install.sh` installs `~/Library/LaunchAgents/cdx-wrapper.mcp-janitor.plist`, which runs `codex-session cleanup-stale-mcp --quiet --trigger-source periodic --require-consecutive-stale` every 15 minutes. Event logs go to `~/.codex/log/mcp-janitor-events.jsonl`, and `codex-session janitor-status --json` or `cdxdoctor` will tell you whether that agent is actually loaded.
- Global/manual `npx @morphllm/morphmcp` runs are still ignored by default so the janitor only touches wrapper-owned account homes unless you explicitly opt into `--include-global`.
- `cdxdoctor` now also reports runtime-helper health, including stale root pids, affected accounts, and broken shared `arg0` helper dirs, so you can spot stale pre-upgrade sessions before they trip `apply_patch`.
- `cdxaudit` now includes `mcp_stale`, `mcp_candidate`, `mcp_rss_mb`, and `runtime_health` columns so you can see which accounts are carrying local MCP memory and whether any account still has stale shared helper sessions attached.
- The current architecture is split on purpose:
  - `codex-account` owns account launch, active/touched state, login/logout, and compatibility shims
  - `codex-auth` owns real auth-health truth
  - `codex-session` owns session pins, session-name sync, rollout cleanup, and post-run maintenance
- Droid has a parallel wrapper now, but its storage model is separate from Codex on purpose:
  - account roots live under `~/.droid-accounts/<account>`
  - auth is isolated per account in `<account>/.factory/auth.encrypted`
  - sessions/history are shared by default with the real `~/.factory`, with per-account opt-out via `droid-account sharing <account> isolated`
  - `ddx resume` is picker-first, while `ddxr` is the smart pinned/active-account path
  - `ddxsessions` reads the shared Droid sessions and shows pinned account labels
  - plain `droid` in a wrapped shell routes through the active Droid account unless you bypass the wrapper with `command droid`
- There are now three resume shapes:
  - `cdx` = fast manual account picker, then launch
  - `cdx resume [session-id-or-thread-name]` = pick account first, then native Codex resume flow
- `cdxr [session-id-or-thread-name]` = smart resume (pinned session account, then healthy active account, then best cached sibling lane for that same identity when one exists, then best cached account, then picker)
  - `codex resume ...` = native command surface, but still routed through the wrapper's auth layer in normal shells
- Resume is less annoying now: `cdxr` no longer dumps you into the picker by default when there is an obvious good account. `cdxr <account>` still pins to that account, and `cdxr <session-id-or-thread-name>` still takes the fastest safe path: pinned session account first, then a healthy active account only when it has a verified `OK/WARN` cached state, then a healthy sibling lane for that same identity when one exists as a real saved root, then the best verified cached `OK/WARN` account globally, then picker only when quota truth is too weak or too weakly matched to auto-choose. Named session targets are resolved against the shared session index first, so commands like `cdxr weekly-review` can jump straight to the real session id instead of making Codex do a slower fuzzy search after account selection. `cdxresume` is an alias for the same flow, `cdxsessions` shows the shared session list directly with thread names next to exact ids plus the pinned account label when one exists, and inside the panel `R` prompts for a session id and resumes the selected account into it.
- When `cdxr` falls back to the account picker and you choose a different account, that selection is promoted to the global active account immediately before the resume handoff, so fresh terminals should follow it too.
- The account picker is quota-aware too: when `cdx`, `cdxr`, or `codex-account pick/repick-resume` asks you to choose an account, it shows cached `OK/WARN/STOP` plus `5h / 7d` remaining so you do not blindly pick a dead account. Multi-lane identities now show explicit lane rows like `swp2063 [plus]` and `swp2063 [team]` instead of being collapsed into duplicate-email aliases. Choosing a `STOP` account asks for confirmation first.
- `cdx` quota surfaces are now stale-cache aware without blocking startup. If the Codex quota cache is old or missing, the picker and panel render immediately with stale or empty quota state instead of waiting on a live refresh, and `cdx` / `cdxr` quietly kick off a background `quota --all --json` refresh so the next decision usually has fresh numbers. Use `G` in the panel or `codex-account quota --all --json` when you want to force live quota truth right away. The background warm path is throttled by `CODEX_QUOTA_PREWARM_COOLDOWN_SECONDS` if you need to tune it.
