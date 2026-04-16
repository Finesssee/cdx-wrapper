# Changelog

All notable changes to `cdx-wrapper` are documented here. This project adheres to
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed
- Extracted shell-init templates (`codex_shell_init`, `droid_shell_init`,
  and their four private POSIX/PowerShell renderers) out of `src/lib.rs`
  into a dedicated `src/shell_init.rs` module. `lib.rs` re-exports the
  two public entry points so existing call sites keep working unchanged.
  This is the first of the planned Track A extractions.

### Added
- `LICENSE` (MIT) and `license = "MIT"` in `Cargo.toml`.
- `rust-toolchain.toml` pinning the toolchain to stable with `clippy` + `rustfmt`.
- `rustfmt.toml` (edition 2024 defaults) and a `cargo fmt --check` CI job.
- `rust-version = "1.87"` MSRV declaration in `Cargo.toml`.
- `deny.toml` and a `cargo-deny check` CI job (licenses, advisories, bans).
- Weekly `cargo audit` via `.github/workflows/audit.yml`.
- Dependabot configuration for Cargo and GitHub Actions updates.
- Tag-triggered release workflow (`.github/workflows/release.yml`) building
  linux-x86_64 / linux-aarch64 / macos-x86_64 / macos-aarch64 / windows-x86_64
  archives with SHA256 checksums.
- Informational coverage job (`.github/workflows/coverage.yml`) via
  `cargo-llvm-cov`.
- Integration test crate under `tests/`:
  - `tests/shell_init.rs` — locks the shape of `codex_shell_init` /
    `droid_shell_init` output for all supported shells.
  - `tests/install.rs` — end-to-end install/uninstall into a temp HOME.
  - `tests/cli_surface.rs` — `--help`, `shell-init`, and error-path checks
    via `assert_cmd`.
  - `tests/lib_unit.rs` — unit tests for stable public library surface
    (`ShellKind::parse`, `default_base_home` env-var precedence,
    `ensure_owner_only_file`, `app_server::probe_path` layout, probe JSON
    round-trip).
- CI `shell-tests` job runs the four existing `tests/*.sh` integration scripts
  against the Bash `codex-account` fixture on every push.
- `CONTRIBUTING.md`, `CHANGELOG.md`, `docs/architecture.md`, `docs/legacy.md`.
- Top-level quickstart section in `README.md`.

### Changed
- CI split into separate `fmt`, `clippy`, `deny`, and per-OS `test` jobs with
  `Swatinem/rust-cache@v2`.
- CI `test` job now runs the Rust `tests/install.rs` integration test; the
  remaining bash/pwsh step is reduced to a thin PATH probe of
  `scripts/install.{sh,ps1}`.

### Fixed
- `codex-account uninstall` now removes the `cdx` and `cdxr` launchers from
  `--bin-dir`; they were previously copied in by `install` but left behind on
  uninstall.

## Prior history

See the `README.md` bullet list and git log for changes predating this file.
