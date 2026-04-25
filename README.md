# cdx-wrapper

Local Codex CLI account wrapper for switching ChatGPT-backed Codex
identities without constant browser login churn. Also ships a parallel
Droid wrapper.

## Quickstart

Requirements: Rust 1.87+ (`edition = "2024"`), `codex` on `PATH`, and
either `bash` / `zsh` (macOS/Linux) or native PowerShell (Windows).

```bash
git clone https://github.com/Finesssee/cdx-wrapper ~/cdx-wrapper
cd ~/cdx-wrapper
cargo build --release \
  --bin cdx --bin cdxr --bin cdxlogin --bin cdxusage \
  --bin codex-account
./scripts/install.sh          # or ./scripts/install.ps1 on Windows
source ~/.zshrc               # or ~/.bashrc, or `. $PROFILE` on PowerShell

cdx login --account personal  # choose browser/device/manual login method
cdx login --account personal --manual-callback  # paste callback URL fallback
cdx usage                     # active account structured usage snapshot
cdx list                      # list saved accounts
cdx migrate                   # import old auth-only account stores
cdx                           # account picker → launch Codex under the selected account
cdxr weekly-review            # resolve a session target, then run codex resume
```

## Design goals

- keep only `auth.json` per account
- share the rest of the Codex state globally under `~/.codex`
- force Codex file auth for wrapper-managed launches
- serialize wrapper-managed launches while `~/.codex/auth.json` is active
- track `active` and `touched` accounts separately
- make the shell commands easy to remember with the `cdx*` family

## Launch contract

`cdx` and `cdxr` swap only `~/.codex/auth.json`. Normal launches do not set
`CODEX_HOME`, so `config.toml`, `AGENTS.md`, sessions, skills, logs, cache, and
history stay shared under the real `~/.codex`.

Every wrapper-managed Codex invocation adds:

```bash
-c 'cli_auth_credentials_store="file"'
```

The wrapper holds a global lock for the full child Codex process. A second
`cdx` / `cdxr` launch is blocked instead of racing the shared auth file.

`cdxlogin` uses a temporary `CODEX_HOME` for login capture, then copies only
the resulting `auth.json` into `~/.codex-accounts/<account>/.codex/auth.json`
and activates it in shared `~/.codex/auth.json`. Failed or interrupted logins
leave the active shared auth untouched.

## Status

The shared-home auth migration has landed for the core Codex surfaces:

- `cdx` — serialized shared-`~/.codex` Codex launch
- `cdx login` — temporary-home login capture that stores only `auth.json`
- `cdx usage` — active-account structured app-server usage snapshot
- `cdx list` / `cdx active` / `cdx use <account>` — account management
- `cdx migrate` — auth-only import from legacy `~/.codex-cdx`
- `cdx install` / `cdx uninstall` — shell and launcher wiring
- `cdxr` — same launch contract, with native `codex resume`

The installer builds and links these Rust binaries when Cargo is
available. `codex-account` remains an internal compatibility binary for old
scripts and installer internals, but the supported command surface is `cdx`.

## Docs

Topic-level docs live in [`docs/`](docs/):

- [`docs/install.md`](docs/install.md) — install flows, shell profiles,
  env-var reference, VPS migration
- [`docs/commands.md`](docs/commands.md) — `cdx` command reference + repo
  layout
- [`docs/accounts.md`](docs/accounts.md) — identity resolution, lane
  dedup, legacy cli-proxy imports, auth metadata
- [`docs/quota.md`](docs/quota.md) — active-account usage snapshot behavior
- [`docs/sessions.md`](docs/sessions.md) — resume shapes, account selection,
  name backfill, post-run queue, rollout storage
- [`docs/runtime.md`](docs/runtime.md) — MCP janitor and legacy runtime notes
- [`docs/droid.md`](docs/droid.md) — Droid wrapper storage model and
  command surface
- [`docs/architecture.md`](docs/architecture.md) — how the Rust binaries
  and legacy Bash fallback fit together
- [`docs/legacy.md`](docs/legacy.md) — legacy `bin/*` scripts and their
  Rust replacements
- [`CONTRIBUTING.md`](CONTRIBUTING.md) — dev setup, testing, PR checklist
- [`CHANGELOG.md`](CHANGELOG.md) — user-facing change history

## License

[MIT](LICENSE).
