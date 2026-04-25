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
  --bin cdx --bin cdxr --bin cdxlogin \
  --bin codex-account --bin codex-auth --bin codex-session \
  --bin cdx-panel --bin droid-account
./scripts/install.sh          # or ./scripts/install.ps1 on Windows
source ~/.zshrc               # or ~/.bashrc, or `. $PROFILE` on PowerShell

cdxlogin --account personal   # log a new Codex account into the wrapper
cdx                           # account picker → launch Codex under the selected account
cdxr weekly-review            # resolve a session target, then run codex resume
cdxpanel                      # full keyboard-driven account panel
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

The pure-Rust migration has landed for the core surfaces:

- `codex-account` — Rust front door in `src/bin/codex-account.rs`
- `codex-auth` — Rust auth probe
- `codex-session` — Rust session ops (pins, name sync, rollout cleanup,
  post-run queue)
- `cdx-panel` — Rust panel
- `droid-account` — Rust Droid launcher
- shell init is generated from Rust
  (`codex-account shell-init zsh|bash|powershell`)

The installer builds and links these Rust binaries when Cargo is
available. The legacy Bash/Python fallback still exists for a small set of
`codex-account` paths: archive-management commands (`clone`, `export`,
`import`, `remove`, `logout`), `login`, and generic external passthroughs
that have not been ported yet. The interactive `cdx` front door no longer
hits the Bash fallback.

## Docs

Topic-level docs live in [`docs/`](docs/):

- [`docs/install.md`](docs/install.md) — install flows, shell profiles,
  env-var reference, VPS migration
- [`docs/commands.md`](docs/commands.md) — full `cdx*` / `ddx*` /
  `codex-account` command reference + repo layout
- [`docs/accounts.md`](docs/accounts.md) — identity resolution, lane
  dedup, cli-proxy imports, auth probe, owner/hot lineage
- [`docs/quota.md`](docs/quota.md) — picker quota states, cache evidence
  tiers, stale-cache behavior, usage boards
- [`docs/sessions.md`](docs/sessions.md) — resume shapes, account selection,
  name backfill, post-run queue, rollout storage
- [`docs/runtime.md`](docs/runtime.md) — app-server wrapping, websocket
  bridge, MCP janitor, doctor/audit runtime columns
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
