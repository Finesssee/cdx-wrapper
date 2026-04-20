# User Testing

## Validation Surface
- **Primary**: `cargo test --all-features` — all assertions are verified through Rust tests
- **Secondary**: `cargo clippy --all-targets --all-features -- -D warnings` — code quality gate

## Validation Concurrency
- Surface: cargo test (single process, internal parallelism)
- Max concurrent validators: 1 (cargo test runs all tests in one invocation)
- Resource cost: minimal (~1.3s for 107 lib tests, ~5s for 159 codex-account tests)

## Flow Validator Guidance: cargo test
- Run from `/home/fsos/Developer/cdx-wrapper` only.
- Use a single validator process for this surface; `cargo test` already uses internal parallelism and must not overlap with another validator on the same repo.
- Stay inside repo-local temp fixtures and `tempfile`-backed test data; never touch real account data under `~/.codex-accounts/`, `~/.codex/`, or `~/.codex-cdx/`.
- Do not edit production source files during validation. Only write the assigned flow report and evidence artifacts.
- Treat `cargo test --all-features` as the primary assertion surface. Use `cargo clippy --all-targets --all-features -- -D warnings` as the secondary quality gate, and record any relevant named tests that map to assertions.
