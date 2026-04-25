# Install and configuration

Supported shells: `bash`, `zsh`, native PowerShell. Supported platforms: macOS,
Linux, Windows.

## One-liner

```bash
git clone https://github.com/Finesssee/cdx-wrapper ~/cdx-wrapper
cd ~/cdx-wrapper
cargo build --release \
  --bin cdx --bin cdxr --bin cdxlogin --bin cdxusage \
  --bin codex-account
./scripts/install.sh          # or ./scripts/install.ps1 on Windows
source ~/.zshrc               # or ~/.bashrc, or `. $PROFILE` on PowerShell
```

`scripts/install.sh` auto-detects `~/.zshrc` or `~/.bashrc`, and
`scripts/install.ps1` bootstraps the same install flow for PowerShell.
`codex-account install` owns the shell-profile wiring directly.

## Rust front-door install

```bash
cargo build --release \
  --bin cdx --bin cdxr --bin cdxlogin --bin cdxusage \
  --bin codex-account
~/cdx-wrapper/target/release/codex-account install
source ~/.zshrc
```

## Explicit installer flags

```bash
codex-account install --shell zsh --bin-dir ~/.local/bin --profile ~/.zshrc
codex-account install --shell powershell \
  --bin-dir ~/bin --profile ~/Documents/PowerShell/Microsoft.PowerShell_profile.ps1
codex-account install --bin-dir ~/.local/bin --no-profile
codex-account uninstall --bin-dir ~/.local/bin --profile ~/.zshrc
```

Env overrides: `CDX_WRAPPER_BIN_DIR`, `CDX_WRAPPER_RC_FILE`,
`CDX_WRAPPER_DISABLE_MCP_JANITOR=1`, `CDX_WRAPPER_LAUNCH_AGENT_PATH`.

Installed `cdx*` launchers are generated from Rust rather than symlinked from
the repo Bash scripts, so they travel cleanly across machines and never get
stuck behind stale in-memory shell functions.

## Shell support

- Native `codex` is intentionally left untouched. Use `cdx` / `cdxr` when you
  want account switching.
- The `cdx*` helper surface is installed as real launchers in your bin dir.
- `codex-account install` no longer wires Droid shell helpers or the legacy MCP
  janitor LaunchAgent by default.

## Runtime env vars

The core Codex launchers use shared `~/.codex` state and only swap
`auth.json`. These env vars control the remaining runtime edges:

| variable | used by |
|---|---|
| `CODEX_ACCOUNT_ROOT` | override `~/.codex-accounts` |
| `CDX_CODEX_BIN` | path to the real `codex` binary |
| `CDX_PRESERVE_PROVIDER_ENV=1` | keep host `OPENAI_*` overrides when launching |
| `CDX_USAGE_TIMEOUT_SECONDS` | timeout for `cdxusage` status probes |
| `DROID_USAGE_TOOL` | `ddxusage` |
| `DROID_USAGE_CACHE_FILE` | Droid audit / picker quota snapshots |
| `DROID_USAGE_LIVE_TOOL` | `ddxlive` (falls back to `AI_USAGE_LIVE_TOOL`) |

`cdx`, `cdxr`, `cdxlogin`, and `cdxusage` are installed as real binaries. The
old quota/panel alias surface is not installed by default.

## Machine paths

- shared Codex state: `~/.codex`
- per-account auth roots: `~/.codex-accounts`
- per-account Droid roots: `~/.droid-accounts`

v2 launchers also respect `CODEX_ACCOUNT_ROOT`. Normal `cdx` / `cdxr` launches
do not set `CODEX_HOME`; native Codex therefore keeps using the real shared
`~/.codex` for config, sessions, skills, logs, cache, and history.

## Shared env layer for wrapped shells

Account sessions use a shared dev-environment layer from the real home.
Interactive account shells (`cdxaccount shell <acct>`) use a tiny wrapper
around the host shell (`zsh` on macOS, `bash` fallback elsewhere) so they
still source the real shell config but restore account-local history.
`XDG_CONFIG_HOME` and `GH_CONFIG_DIR` point at the real `~/.config`, and
real-home `.ssh`, `.npmrc`, and `.acpx` are shared only if they actually
exist. `REAL_HOME` is exported to the real machine home so agents can safely
target paths like `$REAL_HOME/Desktop/...` while `HOME` stays account-local.
Codex auth and `.codex` state still stay account-local under
`~/.codex-accounts/<account>`.

### Provider-env scrubbing

Wrapped Codex launches scrub host-level OpenAI provider overrides like
`OPENAI_API_KEY` and `OPENAI_BASE_URL` before spawning `codex`, so a
machine-global `/etc/environment` or shell export cannot silently hijack
`cdx` into a dead localhost proxy or the wrong provider mode. If you
intentionally want `cdx` to honor those variables for a custom
proxy/provider setup, launch with `CDX_PRESERVE_PROVIDER_ENV=1`.

Old account-local shell/config files are intentionally left in place as
backups when the wrapper switches a path over to the shared model. They are
no longer the active source of truth.

## Move it to a VPS

```bash
rsync -av ~/cdx-wrapper user@your-vps:~/cdx-wrapper
rsync -av ~/.codex user@your-vps:~/.codex
rsync -av ~/.codex-accounts user@your-vps:~/.codex-accounts
ssh user@your-vps
chmod +x ~/cdx-wrapper/scripts/install.sh
~/cdx-wrapper/scripts/install.sh
source ~/.zshrc
cdxdoctor && cdxaudit && cdx
```

If copied auth tokens are rejected on the VPS, just re-run `cdxlogin` there
for the affected accounts.
