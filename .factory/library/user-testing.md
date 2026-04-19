# User Testing

## Validation Surface
- **Primary**: `cargo test --all-features` — all assertions are verified through Rust tests
- **Secondary**: `cargo clippy --all-targets --all-features -- -D warnings` — code quality gate

## Validation Concurrency
- Surface: cargo test (single process, internal parallelism)
- Max concurrent validators: 1 (cargo test runs all tests in one invocation)
- Resource cost: minimal (~1.3s for 107 lib tests, ~5s for 159 codex-account tests)
