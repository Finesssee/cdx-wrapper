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
`cdx install` is the supported front door for shell-profile wiring.

On Windows, run the install script from PowerShell:

```powershell
git clone https://github.com/Finesssee/cdx-wrapper $HOME\cdx-wrapper
Set-Location $HOME\cdx-wrapper
.\scripts\install.ps1 --shell powershell `
  --bin-dir "$HOME\.local\bin" `
  --profile $PROFILE
. $PROFILE
```

## Rust front-door install

```bash
cargo build --release \
  --bin cdx --bin cdxr --bin cdxlogin --bin cdxusage \
  --bin codex-account
~/cdx-wrapper/target/release/cdx install
source ~/.zshrc
```

## Explicit installer flags

```bash
cdx install --shell zsh --bin-dir ~/.local/bin --profile ~/.zshrc
cdx install --shell powershell \
  --bin-dir ~/bin --profile ~/Documents/PowerShell/Microsoft.PowerShell_profile.ps1
cdx install --bin-dir ~/.local/bin --no-profile
cdx uninstall --bin-dir ~/.local/bin --profile ~/.zshrc
```

Env overrides: `CDX_WRAPPER_BIN_DIR`, `CDX_WRAPPER_RC_FILE`,
`CDX_WRAPPER_DISABLE_MCP_JANITOR=1`, `CDX_WRAPPER_LAUNCH_AGENT_PATH`.

Installed `cdx*` launchers are generated from Rust rather than symlinked from
the repo Bash scripts, so they travel cleanly across machines and never get
stuck behind stale in-memory shell functions. The compiled binaries are copied
to `~/.local/share/cdx-wrapper/bin` by default and the launchers point there,
so cleanup of the repo `target/` directory does not break installed tools or
CDXSwitcher.

## Shell support

- Native `codex` is intentionally left untouched. Use `cdx` / `cdxr` when you
  want account switching.
- The `cdx*` helper surface is installed as real launchers in your bin dir.
- `cdx install` no longer wires Droid shell helpers or the legacy MCP
  janitor LaunchAgent by default.

## Runtime env vars

The core Codex launchers use wrapper CLI state under `~/.codex-cli` and only
swap that home's `auth.json`. These env vars control the remaining runtime
edges:

| variable | used by |
|---|---|
| `CODEX_ACCOUNT_ROOT` | override `~/.codex-accounts` |
| `CDX_CODEX_HOME` | override wrapper CLI Codex home, default `~/.codex-cli` |
| `CDX_CODEX_BIN` | path to the real `codex` binary |
| `CDX_PRESERVE_PROVIDER_ENV=1` | keep host `OPENAI_*` overrides when launching |
| `CDX_USAGE_TIMEOUT_SECONDS` | timeout for `cdxusage` app-server and fallback status probes |

`cdx`, `cdxr`, `cdxlogin`, and `cdxusage` are installed as real binaries. The
old quota/panel/session/clone/export alias surface is not installed and no
longer has a Bash fallback in the repo.

## Machine paths

- desktop Codex app state: `~/.codex`
- wrapper CLI Codex state: `~/.codex-cli`
- per-account auth roots: `~/.codex-accounts`

v2 launchers also respect `CODEX_ACCOUNT_ROOT`. Normal `cdx` / `cdxr` launches
set `CODEX_HOME=~/.codex-cli` so account switching cannot overwrite the
desktop app's `~/.codex/auth.json`.

On Windows these paths resolve under `%USERPROFILE%`, for example
`C:\Users\<you>\.codex-cli` and `C:\Users\<you>\.codex-accounts`. The CLI
wrapper is the primary supported Windows surface. `cdx app status` also runs on
Windows and reports whether Codex Desktop is present at the Microsoft Store
layout under `C:\Program Files\WindowsApps\OpenAI.Codex_*\app` or common
Electron-style install paths. For nonstandard Desktop installs, set
`CDX_DESKTOP_APP`, `CDX_DESKTOP_CODEX`, and
`CDX_DESKTOP_PLUGIN_MARKETPLACE` before running `cdx app status`,
`cdx app usage`, or `cdx app use`.

## Shared env layer for wrapped shells

Account sessions use a shared dev-environment layer from the real home.
The old account-local interactive shell helper is no longer part of the
supported `cdx` surface. Historical account-local shell/config files may still
exist on disk, but they are not the active launch path.
Interactive account shells in the internal helper use a tiny wrapper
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

Old account-local shell/config files are intentionally left in place as backups
when the wrapper switches a path over to the shared model. They are no longer
the active source of truth.

## Move it to a VPS

```bash
rsync -av ~/cdx-wrapper user@your-vps:~/cdx-wrapper
rsync -av ~/.codex user@your-vps:~/.codex
rsync -av ~/.codex-accounts user@your-vps:~/.codex-accounts
ssh user@your-vps
chmod +x ~/cdx-wrapper/scripts/install.sh
~/cdx-wrapper/scripts/install.sh
source ~/.zshrc
cdx doctor && cdx
```

If copied auth tokens are rejected on the VPS, just re-run `cdxlogin` there
for the affected accounts.
