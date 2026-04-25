# Install and configuration

Supported shells: `bash`, `zsh`, native PowerShell. Supported platforms: macOS,
Linux, Windows.

## One-liner

```bash
git clone https://github.com/Finesssee/cdx-wrapper ~/cdx-wrapper
cd ~/cdx-wrapper
cargo build --release \
  --bin cdx --bin cdxr --bin cdxlogin \
  --bin codex-account --bin codex-auth --bin codex-session \
  --bin cdx-panel --bin droid-account
./scripts/install.sh          # or ./scripts/install.ps1 on Windows
source ~/.zshrc               # or ~/.bashrc, or `. $PROFILE` on PowerShell
```

`scripts/install.sh` auto-detects `~/.zshrc` or `~/.bashrc`, and
`scripts/install.ps1` bootstraps the same install flow for PowerShell.
`codex-account install` owns the shell-profile wiring directly.

## Rust front-door install

```bash
cargo build --release \
  --bin cdx --bin cdxr --bin cdxlogin \
  --bin codex-account --bin codex-auth --bin codex-session \
  --bin cdx-panel --bin droid-account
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

- `shell/cdx.zsh` is intentionally thin: it only wraps plain `codex`. The
  `cdx*` helper surface is installed as real launchers in your bin dir.
- `shell/ddx.zsh` is sourced from `cdx.zsh`, so one shell block enables both
  wrappers.
- On macOS, install also wires a periodic `cdx-wrapper.mcp-janitor`
  LaunchAgent unless you set `CDX_WRAPPER_DISABLE_MCP_JANITOR=1`. See
  [`docs/runtime.md`](runtime.md#mcp-janitor) for details.

## Tool path env vars

The wrapper delegates quota/usage surfaces to external tools. Point it at the
right ones:

| variable | used by |
|---|---|
| `CODEX_QUOTA_TOOL` | `cdxquota`, `codex-account quota` |
| `CODEX_USAGE_CACHE_FILE` | cached quota-aware picker and panel state |
| `AI_USAGE_TOOL` | `cdxusage`, `aiusage` |
| `AI_USAGE_LIVE_TOOL` | `cdxlive`, `aiu` |
| `DROID_USAGE_TOOL` | `ddxusage` |
| `DROID_USAGE_CACHE_FILE` | Droid audit / picker quota snapshots |
| `DROID_USAGE_LIVE_TOOL` | `ddxlive` (falls back to `AI_USAGE_LIVE_TOOL`) |
| `CODEX_APP_SERVER_CACHE_DIR` | app-server probe + instance ledger cache root |
| `CODEX_QUOTA_PREWARM_COOLDOWN_SECONDS` | throttle for background quota warm |
| `CODEX_AUTO_IMPORT_CLIPROXY=0` | disable auto-import of fresh cli-proxy exports |
| `CDX_PRESERVE_PROVIDER_ENV=1` | keep host `OPENAI_*` overrides when launching |

Split `cli-proxy-plus` autodetect now lives in the Rust wrapper itself instead
of shell init, so installed `cdx*` launchers can find quota and usage tooling
even when the current shell was never re-sourced.

## Machine paths

- shared Codex state: `~/.codex`
- per-account auth roots: `~/.codex-accounts`
- per-account Droid roots: `~/.droid-accounts`

v2 launchers also respect `CODEX_ACCOUNT_ROOT`. On shared multi-user setups,
if local `~/.codex-accounts` is missing but a readable shared store exists,
the launcher can fall back to that shared account root while keeping the
current user's own `~/.codex` as the active auth/session home.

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
