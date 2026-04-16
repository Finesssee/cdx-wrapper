# Codex Account Accuracy Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make `codex-account list` and `codex-account list --all` produce more accurate account rows by collapsing stale duplicate rows after local/proxy merge, while preserving genuinely distinct paid lanes.

**Architecture:** Keep the existing account discovery and proxy-overlay pipeline, but add a final deterministic dedupe pass keyed by the physical saved account when rows collapse onto the same underlying account root. The chooser should prefer fresher local/proven rows over stale imported shadows, while still retaining distinct account roots for real separate lanes like separate `plus` and `team` accounts with different account keys.

**Tech Stack:** Rust, `cargo test`, `cargo build`, existing `codex-account` binary in `src/bin/codex-account.rs`

---

### Task 1: Capture the duplicate-account regression with failing tests

**Files:**
- Modify: `src/bin/codex-account.rs`
- Test: `src/bin/codex-account.rs`

- [ ] **Step 1: Write the failing test for duplicate rows with the same saved account**

Add a test that builds two `AccountRecord` rows for the same `account` value, same workspace, same email, but different sources and plan labels:

```rust
#[test]
fn collapse_account_record_duplicates_prefers_proven_local_row() {
    let imported = AccountRecord {
        account: "demo".to_string(),
        email: "demo@example.com".to_string(),
        auth_source: "cliproxy_import".to_string(),
        last_known_plan_type: "plus".to_string(),
        workspace_key: "org:personal".to_string(),
        proven_lane: false,
        note: "proxy".to_string(),
        quota_state: "STOP".to_string(),
        ..sample_account_record("demo")
    };
    let local = AccountRecord {
        account: "demo".to_string(),
        email: "demo@example.com".to_string(),
        auth_source: "fresh_login".to_string(),
        last_known_plan_type: "team".to_string(),
        workspace_key: "org:personal".to_string(),
        proven_lane: true,
        quota_state: "OK".to_string(),
        ..sample_account_record("demo")
    };

    let rows = collapse_duplicate_account_records(vec![imported, local]);

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].account, "demo");
    assert_eq!(rows[0].auth_source, "fresh_login");
    assert_eq!(rows[0].last_known_plan_type, "team");
}
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test --bin codex-account collapse_account_record_duplicates_prefers_proven_local_row -- --exact`

Expected: FAIL because `collapse_duplicate_account_records` does not exist yet.

- [ ] **Step 3: Write the failing test that preserves genuinely distinct saved accounts**

Add a second test proving we only collapse duplicate rows for the same saved account key, not separate roots that happen to share an email:

```rust
#[test]
fn collapse_account_record_duplicates_keeps_distinct_saved_accounts() {
    let plus = AccountRecord {
        account: "demo-plus".to_string(),
        email: "demo@example.com".to_string(),
        auth_source: "cliproxy_import".to_string(),
        last_known_plan_type: "plus".to_string(),
        ..sample_account_record("demo-plus")
    };
    let team = AccountRecord {
        account: "demo-team".to_string(),
        email: "demo@example.com".to_string(),
        auth_source: "fresh_login".to_string(),
        last_known_plan_type: "team".to_string(),
        ..sample_account_record("demo-team")
    };

    let rows = collapse_duplicate_account_records(vec![plus, team]);

    assert_eq!(rows.len(), 2);
}
```

- [ ] **Step 4: Run the test to verify it fails for the expected reason**

Run: `cargo test --bin codex-account collapse_account_record_duplicates_keeps_distinct_saved_accounts -- --exact`

Expected: FAIL because the helper still does not exist.

- [ ] **Step 5: Commit the red-state checkpoint**

```bash
git add src/bin/codex-account.rs
git commit -m "test: capture codex account duplicate-row regressions"
```

### Task 2: Implement the duplicate-row collapse with minimal code

**Files:**
- Modify: `src/bin/codex-account.rs`
- Test: `src/bin/codex-account.rs`

- [ ] **Step 1: Add a focused helper to collapse duplicate account rows**

Add a helper near the existing row-merging logic:

```rust
fn collapse_duplicate_account_records(rows: Vec<AccountRecord>) -> Vec<AccountRecord> {
    let mut grouped = std::collections::BTreeMap::<String, Vec<AccountRecord>>::new();
    let mut passthrough = Vec::new();

    for row in rows {
        let key = row.account.trim().to_ascii_lowercase();
        if key.is_empty() {
            passthrough.push(row);
        } else {
            grouped.entry(key).or_default().push(row);
        }
    }

    passthrough.extend(grouped.into_values().map(choose_visible_account_record));
    passthrough
}
```

Reuse a single chooser function rather than duplicating ranking logic inline.

- [ ] **Step 2: Add a chooser that prefers the best visible record for one saved account**

Implement a small chooser using the same priorities already used elsewhere:

```rust
fn choose_visible_account_record(group: Vec<AccountRecord>) -> AccountRecord {
    group
        .into_iter()
        .max_by(|left, right| {
            (
                left.active,
                left.touched,
                left.favorite,
                left.proven_lane,
                account_record_auth_source_rank(left),
                account_record_quota_rank(left),
                left.note != "proxy",
                left.note.contains("cli-proxy-plus"),
                !left.route_blocked_reason.is_empty(),
                !left.last_known_plan_type.is_empty(),
                std::cmp::Reverse(left.account.len()),
                std::cmp::Reverse(left.account.as_str()),
            )
                .cmp(&(
                    right.active,
                    right.touched,
                    right.favorite,
                    right.proven_lane,
                    account_record_auth_source_rank(right),
                    account_record_quota_rank(right),
                    right.note != "proxy",
                    right.note.contains("cli-proxy-plus"),
                    !right.route_blocked_reason.is_empty(),
                    !right.last_known_plan_type.is_empty(),
                    std::cmp::Reverse(right.account.len()),
                    std::cmp::Reverse(right.account.as_str()),
                ))
        })
        .expect("account group should not be empty")
}
```

- [ ] **Step 3: Apply the helper after the existing merge/collapse pipeline**

Update `account_records_all(...)` so the final `rows` returned go through:

```rust
rows = collapse_duplicate_account_records(rows);
```

Place this after the existing plus-collapse and before the final sort return path so it sees the fully merged row set.

- [ ] **Step 4: Run the new focused tests and make them pass**

Run: `cargo test --bin codex-account collapse_account_record_duplicates_ -- --nocapture`

Expected: PASS

- [ ] **Step 5: Commit the green-state checkpoint**

```bash
git add src/bin/codex-account.rs
git commit -m "fix: collapse stale duplicate codex account rows"
```

### Task 3: Protect the filtered list behavior and verify against the live store

**Files:**
- Modify: `src/bin/codex-account.rs`
- Test: `src/bin/codex-account.rs`

- [ ] **Step 1: Add a regression test for the filtered account list**

Add a test that drives `account_records(...)` from a synthetic environment and proves the filtered view keeps all usable rows but does not duplicate the same account key after merge.

- [ ] **Step 2: Run the targeted list/account-record test block**

Run: `cargo test --bin codex-account account_records_ collapse_account_record_duplicates_`

Expected: PASS

- [ ] **Step 3: Rebuild the release binary**

Run: `cargo build --release --bin codex-account`

Expected: PASS

- [ ] **Step 4: Verify against the live account store**

Run:

```bash
./target/release/codex-account list --json | jq 'length'
./target/release/codex-account list --all --json | jq 'length'
./target/release/codex-account list --json | jq '[group_by(.account)[] | select(length>1)]'
```

Expected:
- normal list count reflects the usable pool
- raw list count reflects the full store
- duplicate groups by `.account` are empty

- [ ] **Step 5: Commit the verification checkpoint**

```bash
git add src/bin/codex-account.rs docs/superpowers/plans/2026-04-12-codex-account-accuracy.md
git commit -m "test: verify codex account list accuracy"
```
