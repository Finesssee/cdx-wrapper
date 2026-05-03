# Contributing to cdx-wrapper

Thanks for taking a look. This project is mid-migration from a Bash/Python
implementation (`bin/`) to a Rust rewrite (`src/`). Most new work should land in
Rust.

## Dev setup

Requirements:

- Rust 1.87 or newer (`rust-toolchain.toml` pins stable automatically if you use
  [`rustup`](https://rustup.rs/)).
- A working `codex` binary on `PATH` if you want to exercise end-to-end flows.

Clone and build:

```bash
git clone https://github.com/Finesssee/cdx-wrapper
cd cdx-wrapper
cargo build --release \
  --bin cdx --bin cdxr --bin cdxlogin --bin cdxusage \
  --bin codex-account
```

## The PR checklist

Before opening a PR, run locally:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
```

CI runs the same three checks plus `cargo-deny check` and a per-OS install smoke
on Linux. macOS and Windows checks are intentionally manual or release-only to
avoid paid Actions usage on every push and PR. PRs that change dependencies
should also pass `cargo deny check` locally.

## Repo layout

- `src/lib.rs` — shared helpers (shell-init templates, auth path resolution).
- `src/bin/` — binaries (`cdx`, `cdxr`, `cdxlogin`, `cdxusage`,
  `codex-account`).
- `src/v2/` — account resolution, shared CLI-home launch, Desktop bridge,
  usage, health, and doctor checks.
- `src/app_server.rs` — Codex app-server probe snapshot + websocket bridge.
- `src/runtime_health.rs` — stale Codex runtime detection and cleanup.
- `bin/` — legacy Bash/Python implementations kept as fallback; see
  [`docs/legacy.md`](docs/legacy.md).
- `tests/` — integration tests (currently mixed Rust + shell; see below).
- `scripts/install.sh` / `scripts/install.ps1` — installer shims.

See [`docs/architecture.md`](docs/architecture.md) for the module-level view.

## Style

- Prefer `anyhow::Context` over bare `?` at I/O/env/JSON boundaries.
- New errors that callers need to branch on should live in a `thiserror` enum,
  not be matched on string messages.
- Keep `src/bin/*.rs` thin: CLI parsing + dispatch belong there, everything
  else in a library module.
- Follow `cargo fmt` output. `rustfmt.toml` pins the project defaults.

## Adding a new CLI command

1. Add the subcommand to the relevant `Commands` enum in `src/bin/<binary>.rs`.
2. Implement the handler in a focused module under `src/<area>/`, not inline.
3. Add unit tests next to the handler and, if user-visible, an integration test
   under `tests/`.
4. Update `CHANGELOG.md` under `[Unreleased]`.

## Commit messages

Follow the existing convention: `type: short summary`, e.g.
`fix: collapse duplicate codex lane roots`. Common types: `feat`, `fix`,
`test`, `docs`, `refactor`, `chore`.

## License

By contributing, you agree your contributions are licensed under the MIT
License (see [`LICENSE`](LICENSE)).
