# Codex Account Stale Reset Refresh Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Automatically refresh stale app-server quota probes when a cached `STOP` state has already passed its reset time, so `codex-account usage` does not keep showing exhausted accounts after they have reset.

**Architecture:** Keep the canonical data source as local account roots plus app-server probes. Add a narrow stale-detection helper that only targets cached `STOP` probes with passed reset timestamps, then refresh those probes in the account-list path instead of reusing obviously stale data.

**Tech Stack:** Rust, serde_json, chrono, existing app-server probe cache + test helpers

---

### Task 1: Document the stale-after-reset behavior with a failing test

**Files:**
- Modify: `src/bin/codex-account.rs`

- [ ] **Step 1: Write the failing test**

Add a test proving that a cached probe marked `STOP` with a reset timestamp already in the past must not be reused unchanged by the account-list path.

- [ ] **Step 2: Run the focused test to verify it fails**

Run: `cargo test --bin codex-account account_list_refreshes_stopped_probe_once_reset_has_passed -- --exact`

Expected: FAIL because the current implementation just reuses the cached probe.

### Task 2: Implement targeted refresh logic

**Files:**
- Modify: `src/bin/codex-account.rs`

- [ ] **Step 1: Add a helper that detects stale exhausted probes**

Teach the helper to return true only when:
- the cached probe is healthy enough to parse
- the quota summary is `STOP`
- at least one exhausted quota window has a reset timestamp in the past

- [ ] **Step 2: Use that helper in the account-list probe path**

Refresh the probe instead of reusing the cached file when the helper says the cached `STOP` result is stale-after-reset.

- [ ] **Step 3: Keep behavior narrow**

Do not start refreshing every stale probe. Only refresh the obviously wrong case where a reset has already passed but the cached state still says `STOP`.

### Task 3: Verify

**Files:**
- Modify: `src/bin/codex-account.rs`

- [ ] **Step 1: Re-run the focused tests**

Run: `cargo test --bin codex-account account_list_refreshes_stopped_probe_once_reset_has_passed -- --exact`

Expected: PASS

- [ ] **Step 2: Run nearby regression coverage**

Run: `cargo test --bin codex-account account_list_reuses_cached_app_server_probe_instead_of_blocking_on_refresh cached_error_probes_expire_faster_than_healthy_probes -- --exact`

Expected: PASS

- [ ] **Step 3: Build the binary**

Run: `cargo build --release --bin codex-account`

Expected: PASS
