# Codex Account Canonical Truth Refactor Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Refactor `codex-account` so the default and `--all` data views are built from local Codex account roots plus app-server truth, not from merged CLIProxy snapshot synthesis.

**Architecture:** Split account-record construction into local-root-based pipelines: one for physical inventory (`--all`) and one for visible/canonical accounts (default). Keep app-server probe and app-server usage overlays as authoritative live/native data, but demote CLIProxy usage snapshots to discovery/import paths instead of letting them define account truth in `list`.

**Tech Stack:** Rust, `cargo test`, `cargo build`, `src/bin/codex-account.rs`

---

### Task 1: Capture the canonical-truth regression with failing tests

**Files:**
- Modify: `src/bin/codex-account.rs`
- Test: `src/bin/codex-account.rs`

- [ ] **Step 1: Write a failing test that `account_records_all` does not synthesize proxy-only rows**

Add a test that creates one local account root and one CLIProxy usage snapshot row for a different email/account that does not exist locally.

```rust
#[test]
fn account_records_all_ignores_proxy_only_rows() {
    let _guard = env_lock();
    let env = test_env("account-records-all-ignores-proxy-only");
    write_test_account(
        &env,
        "local-demo",
        &json!({
            "email": "local@example.com",
            "identity_key": "user:local",
            "lane_key": "team",
            "auth_source": "fresh_login"
        }),
    );
    write_cliproxy_usage_snapshot(
        &env,
        &json!({
            "accounts": [{
                "source_account": "proxy-only",
                "email": "proxy@example.com",
                "label": "proxy-only",
                "planType": "plus",
                "quota": {
                    "allowed": true,
                    "primary_window": {"remaining_percent": 90},
                    "secondary_window": {"remaining_percent": 80}
                }
            }]
        }),
    );

    let rows = account_records_all(&env).expect("account records");

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].account, "local-demo");
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test --bin codex-account account_records_all_ignores_proxy_only_rows -- --exact`

Expected: FAIL because the current merge path still injects the proxy-only row.

- [ ] **Step 3: Write a failing test that `--all` follows physical roots, not visible dedupe**

Add a test that creates two local account roots that should both remain visible in `account_records_all`, even if a visible/canonical path would normally dedupe them later.

```rust
#[test]
fn account_records_all_keeps_physical_inventory_roots() {
    let _guard = env_lock();
    let env = test_env("account-records-all-physical-roots");
    write_test_account(... first root ...);
    write_test_account(... second root ...);

    let rows = account_records_all(&env).expect("account records");

    assert_eq!(rows.len(), 2);
}
```

- [ ] **Step 4: Run the test to verify it fails or proves current behavior is wrong**

Run: `cargo test --bin codex-account account_records_all_keeps_physical_inventory_roots -- --exact`

Expected: FAIL if current merged logic collapses or mutates the physical inventory semantics.

- [ ] **Step 5: Commit the red checkpoint**

```bash
git add src/bin/codex-account.rs
git commit -m "test: capture canonical account truth regressions"
```

### Task 2: Split physical inventory from visible/canonical account truth

**Files:**
- Modify: `src/bin/codex-account.rs`
- Test: `src/bin/codex-account.rs`

- [ ] **Step 1: Add a helper that builds account rows from a supplied local account-meta list**

Extract the local-row assembly from `account_records_all(...)` into a helper that accepts:

```rust
fn build_local_account_records(
    env: &Env,
    source_rows: Vec<ResolvedAccountMeta>,
) -> Result<Vec<AccountRecord>>
```

This helper should:
- keep app-server probe plan/quota overlays
- keep session/process/activity overlays
- keep metadata-derived route-blocked fields
- not touch CLIProxy snapshots

- [ ] **Step 2: Make `account_records_all` use physical local roots**

Update `account_records_all(...)` to call:

```rust
build_local_account_records(env, physical_account_metas(env)?)
```

Then apply:
- app-server usage summary
- process/session/activity summaries
- final sort

Do not merge in `load_cliproxy_account_records(...)`.

- [ ] **Step 3: Make the default filtered view use visible/canonical local accounts**

Update `account_records(...)` to use:

```rust
filter_active_account_records(build_local_account_records(env, resolved_account_metas(env)?)?)
```

This preserves canonical visible behavior for the default list while keeping `--all` as true physical inventory.

- [ ] **Step 4: Keep CLIProxy data out of the truth path**

Do not delete CLIProxy support entirely. Leave it in place for:
- import/discovery
- resolve-account helpers
- explicit proxy-oriented commands

But remove it from `list` truth assembly.

- [ ] **Step 5: Run the focused tests and make them pass**

Run:

```bash
cargo test --bin codex-account account_records_all_ignores_proxy_only_rows -- --exact
cargo test --bin codex-account account_records_all_keeps_physical_inventory_roots -- --exact
```

Expected: PASS

- [ ] **Step 6: Commit the green checkpoint**

```bash
git add src/bin/codex-account.rs
git commit -m "refactor: derive codex account truth from local roots and app-server"
```

### Task 3: Verify native-like data behavior end-to-end

**Files:**
- Modify: `src/bin/codex-account.rs`
- Test: `src/bin/codex-account.rs`

- [ ] **Step 1: Run the broader account-record test block**

Run:

```bash
cargo test --bin codex-account account_records_
```

Expected: PASS

- [ ] **Step 2: Build the release binary**

Run:

```bash
cargo build --release --bin codex-account
```

Expected: PASS

- [ ] **Step 3: Verify live counts**

Run:

```bash
find /home/fsos/.codex-accounts -mindepth 2 -maxdepth 2 -name .codex-account.json | wc -l
./target/release/codex-account list --all --json | jq 'length'
./target/release/codex-account list --json | jq 'length'
```

Expected:
- physical roots on disk and `--all` align much more closely
- default list is a filtered local/canonical truth view
- proxy-only rows no longer appear in `list`

- [ ] **Step 4: Verify no duplicate saved accounts remain**

Run:

```bash
./target/release/codex-account list --all --json | jq '[group_by(.account)[] | select(length>1)] | length'
./target/release/codex-account list --json | jq '[group_by(.account)[] | select(length>1)] | length'
```

Expected: `0` for both

- [ ] **Step 5: Commit the verification checkpoint**

```bash
git add src/bin/codex-account.rs docs/superpowers/plans/2026-04-12-codex-account-canonical-truth.md
git commit -m "test: verify canonical codex account truth output"
```
