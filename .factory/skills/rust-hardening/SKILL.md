---
name: rust-hardening
description: Adds regression tests and runtime invariant guards to Rust modules
---

# Rust Hardening Worker

NOTE: Startup and cleanup are handled by `worker-base`. This skill defines the WORK PROCEDURE.

## When to Use This Skill

Features that add regression tests, runtime assertions/guards, or invariant checks to existing Rust code. The implementation code already exists and works — this worker adds the safety net.

## Required Skills

None.

## Work Procedure

1. **Read the feature description carefully.** Understand which root cause this feature targets and what specific tests/guards are needed.

2. **Read existing code and tests.** Before writing anything:
   - Read the target module(s) listed in the feature description
   - Read existing `#[cfg(test)]` blocks in those modules to understand patterns
   - Read `.factory/library/architecture.md` for system overview
   - Note the `test_env(name)` helper pattern, `env_guard()` for env var tests, `candidate()` builder for selector tests

3. **Write tests first (RED).** For each assertion in `fulfills`:
   - Write a failing test that captures the regression scenario
   - Use `tempfile::TempDir` for all filesystem fixtures
   - Use descriptive test names: `test_{area}_{what_is_verified}`
   - Unit tests go in the module's `#[cfg(test)]` block; integration tests go in `tests/`
   - Run `cargo test --all-features` to confirm the test fails or passes as expected

4. **Add runtime guards (if feature requires them).** Guards are code changes in the production path:
   - Use `debug_assert!` for invariants that indicate programming errors
   - Use `tracing::warn!` + `Result::Err` for conditions that could happen in the wild
   - Never panic in release mode for recoverable conditions
   - Keep guards minimal and focused — one check per invariant

5. **Make tests pass (GREEN).** If tests were written for existing behavior, they should already pass. If tests were written for new guard behavior, implement the guard to make them pass.

6. **Run full validation:**
   - `cargo test --all-features` — all tests pass
   - `cargo clippy --all-targets --all-features -- -D warnings` — no warnings
   - `cargo fmt --all -- --check` — properly formatted

7. **Commit** with a descriptive message referencing the root cause number.

## Example Handoff

```json
{
  "salientSummary": "Added 4 regression tests for auth writeback (RC2): persist_runtime_auth copies refreshed tokens back to account snapshot, identity validation rejects cross-account writeback, writeback skipped when auth unchanged, permission bits preserved. All 308 tests pass, clippy clean.",
  "whatWasImplemented": "4 unit tests in src/v2/launch.rs #[cfg(test)] block covering auth writeback persistence, identity validation guard, no-op writeback when unchanged, and file permission preservation. Added debug_assert in persist_runtime_auth verifying account key matches auth file path.",
  "whatWasLeftUndone": "",
  "verification": {
    "commandsRun": [
      { "command": "cargo test --all-features", "exitCode": 0, "observation": "308 passed, 0 failed, 1 ignored" },
      { "command": "cargo clippy --all-targets --all-features -- -D warnings", "exitCode": 0, "observation": "no warnings" },
      { "command": "cargo fmt --all -- --check", "exitCode": 0, "observation": "no formatting issues" }
    ],
    "interactiveChecks": []
  },
  "tests": {
    "added": [
      {
        "file": "src/v2/launch.rs",
        "cases": [
          { "name": "test_auth_writeback_persists_refreshed_tokens", "verifies": "RC2: refreshed auth copied to account snapshot" },
          { "name": "test_auth_writeback_identity_validation", "verifies": "RC2: guard rejects cross-account auth" },
          { "name": "test_auth_writeback_noop_when_unchanged", "verifies": "RC2: no write when auth identical" },
          { "name": "test_auth_writeback_preserves_permissions", "verifies": "RC2: 600 perms on written auth" }
        ]
      }
    ]
  },
  "discoveredIssues": []
}
```

## When to Return to Orchestrator

- Target module has changed significantly from what architecture.md describes (functions renamed/removed)
- Existing test helpers (test_env, env_guard, candidate) don't support the test scenario and would need substantial modification
- A runtime guard would require changing a public API signature
