# Environment

**What belongs here:** Required env vars, external API keys/services, dependency quirks, platform-specific notes.
**What does NOT belong here:** Service ports/commands (use `.factory/services.yaml`).

---

## Toolchain
- Rust stable (edition 2024, rust-version 1.87)
- Components: clippy, rustfmt
- cargo-deny for license/advisory audit

## Test Dependencies
- `tempfile` crate for isolated temp directories
- `assert_cmd` + `predicates` for CLI integration tests
- `TEST_ENV_LOCK` static mutex for tests that modify env vars (required to prevent races)

## Platform Notes
- Tests must pass on ubuntu/macos/windows CI matrix
- `bin/codex-account` is a bash script that must work on Bash 3.2 (macOS ships with old bash)
- File permission tests use `#[cfg(unix)]` guards since Windows has different permission model
