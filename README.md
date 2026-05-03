# cdx-wrapper

Local Codex CLI account wrapper for switching ChatGPT-backed Codex
identities without constant browser login churn.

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

cdx login                     # choose browser/device/manual login method
cdx login --bulk              # keep adding accounts in one interactive run
cdx login --manual-callback   # paste callback URL fallback
cdx status --json             # one non-mutating state snapshot for agents
cdx config guard              # repair file auth, gpt-5.5, fast-mode opt-out
cdx usage                     # active account structured usage snapshot
cdx usage --all               # all usable accounts, 5h/7d, local reset times
cdx usage --all --cached      # instant cached all-account usage
cdx health --all              # usage health + suggested next account
cdx doctor --deep             # CLI + Desktop readiness check
cdx list                      # list saved accounts
cdx explain personal          # inspect one account and its live usage
cdx migrate                   # import old auth-only account stores
cdx                           # account picker → launch Codex under the selected account
cdxr weekly-review            # resolve a session target, then run codex resume
```

## Design goals

- keep only `auth.json` per account
- share the rest of the Codex state globally under `~/.codex`
- force Codex file auth for wrapper-managed launches
- serialize wrapper-managed launches while `~/.codex-cli/auth.json` is active
- track `active` and `touched` accounts separately
- make the shell commands easy to remember with the `cdx*` family

## Launch contract

`cdx` and `cdxr` run native Codex with `CODEX_HOME=~/.codex-cli`. That keeps
wrapper CLI auth, sessions, logs, cache, and history separate from the desktop
Codex app, which continues to own the real `~/.codex`.

During setup, the wrapper links non-secret context files from `~/.codex` into
`~/.codex-cli` when they exist. On Windows, where symlink creation is not
always available, the wrapper copies those paths instead:

- `config.toml`
- `AGENTS.md`
- `skills`
- `plugins/cache/openai-bundled`

The wrapper swaps only `~/.codex-cli/auth.json`; it does not activate accounts
by overwriting desktop `~/.codex/auth.json`.

Because desktop and wrapper CLI auth are now separate, a desktop reauth does
not refresh CLI account snapshots. Use `cdx login` when `cdx doctor` reports a
revoked or expired CLI token.

Every wrapper-managed Codex invocation adds:

```bash
-c 'cli_auth_credentials_store="file"'
-c 'model="gpt-5.5"'
-c 'model_reasoning_effort="medium"'
-c 'service_tier="flex"'
-c 'features.fast_mode=false'
-c 'notice.fast_default_opt_out=true'
```

The wrapper also strips fast model selections such as `gpt-5.5-fast` from
wrapper-managed launch arguments. `cdx config guard` repairs the shared
`config.toml` and clears Codex.app persisted service-tier overrides without
writing Desktop-unsupported `service_tier = "flex"` into Desktop-readable state.

The wrapper holds a global lock for the full child Codex process. A second
`cdx` / `cdxr` launch is blocked instead of racing the shared auth file.

`cdxlogin` uses a temporary `CODEX_HOME` for login capture, then copies only
the resulting `auth.json` into `~/.codex-accounts/<account>/.codex/auth.json`
and activates it in `~/.codex-cli/auth.json`. Failed or interrupted logins
leave the active shared auth untouched. After native login succeeds, `cdx`
queries Codex's app-server account/rate-limit data from that temporary home,
records the confirmed plan in account metadata, activates paid accounts, and
rejects free-tier and unknown-plan accounts before saving or activation.

`cdx login --bulk` repeats that same login capture in one terminal run. Each
pass derives the account label from the logged-in Codex identity, saves or
updates it, and then asks whether to login another account.

## Status

The shared CLI-home auth migration has landed for the core Codex surfaces:

- `cdx` — serialized shared-`~/.codex-cli` Codex launch
- `cdx login` — temporary-home login capture that stores only `auth.json`
- `cdx status` — one non-mutating CLI/Desktop/config/account/lock snapshot for agents
- `cdx config guard` — align shared config for file auth, gpt-5.5, CLI launch guardrails, and fast-mode opt-out without forcing Desktop to `flex`
- `cdx usage` — active-account structured app-server usage snapshot
- `cdx usage --all` — all usable accounts with local-time 5h/7d limits
- `cdx health --all` — all-account usage health with a suggested next account
- `cdx app status` / `cdx app usage` — Codex.app diagnostics from a temporary
  Desktop-auth snapshot
- `cdx app use <account>` — make one saved `cdx` account the active
  Codex.app `~/.codex/auth.json`
- `apps/CDXSwitcher` — optional macOS menu-bar UI for switching CLI/Desktop
  accounts through the `cdx` command surface, with usage notifications and a
  suggested next account
- `apps/CDXSwitcher.Windows` — optional Windows desktop UI for the same
  CLI/Desktop account switching and usage alert workflow
- `cdx list` / `cdx active` / `cdx use <account>` — account management
- `cdx explain <account>` — one-account metadata and live usage diagnostics
- `cdx migrate` — auth-only import from legacy `~/.codex-cdx`
- `cdx install` / `cdx uninstall` — shell and launcher wiring
- `cdxr` — same launch contract, with native `codex resume`

Windows support covers the CLI account wrapper: `cdx login`, `cdx`, `cdxr`,
`cdx usage`, and account management. `cdx app status` also runs on Windows and
detects the Microsoft Store Codex app under
`C:\Program Files\WindowsApps\OpenAI.Codex_*\app`. `cdx app usage` and
`cdx app use` require a signed-in Windows Codex Desktop install with a bundled
`codex.exe`. If Codex Desktop is installed in a nonstandard location, set
`CDX_DESKTOP_APP`, `CDX_DESKTOP_CODEX`, and optionally
`CDX_DESKTOP_PLUGIN_MARKETPLACE`.

Before `cdx` or `cdxr` starts a Codex TUI, it verifies the selected account's
current plan through Codex app-server data. If Codex reports the account has
fallen to the free tier, the wrapper marks that account quarantined in
`.codex-account.json`, hides it from normal selection, and refuses the launch.

The installer still ships the internal `codex-account` compatibility binary so
older installer/account-management paths keep working, but the supported user
command surface is `cdx`.

## Docs

Topic-level docs live in [`docs/`](docs/):

- [`docs/install.md`](docs/install.md) — install flows, shell profiles,
  env-var reference, VPS migration
- [`docs/commands.md`](docs/commands.md) — `cdx` command reference + repo
  layout
- [`docs/accounts.md`](docs/accounts.md) — identity resolution, lane
  dedup, explicit legacy cli-proxy import notes, auth metadata
- [`docs/quota.md`](docs/quota.md) — active-account usage snapshot behavior
- [`docs/sessions.md`](docs/sessions.md) — resume shapes, account selection,
  name backfill, post-run queue, rollout storage
- [`docs/runtime.md`](docs/runtime.md) — shared CLI-home runtime and pruned legacy notes
- [`docs/architecture.md`](docs/architecture.md) — how the Rust binaries
  fit together
- [`docs/windows-validation.md`](docs/windows-validation.md) — Windows CLI and
  Codex Desktop validation flow
- [`docs/release-checklist.md`](docs/release-checklist.md) — release and cost
  guard checklist
- [`docs/legacy.md`](docs/legacy.md) — pruned legacy script history and
  Rust replacements
- [`CONTRIBUTING.md`](CONTRIBUTING.md) — dev setup, testing, PR checklist
- [`CHANGELOG.md`](CHANGELOG.md) — user-facing change history

## License

[MIT](LICENSE).
