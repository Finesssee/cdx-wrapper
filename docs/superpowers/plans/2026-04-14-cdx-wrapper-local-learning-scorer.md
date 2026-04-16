# cdx-wrapper Local Learning Scorer Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a small local offline learning layer to `cdx-wrapper` that slowly improves account ranking without overriding hard safety rules.

**Architecture:** Keep the current hard gates for `STOP`, blocked, and stale-refresh behavior. Add a JSON-backed per-account routing memory with a small trust score and success/failure counters, then use that score only as a secondary ranking signal for picker and smart-resume decisions.

**Tech Stack:** Rust, serde_json, chrono, existing `codex-account.rs` picker/smart-resume flow

---

### Task 1: Define the local routing memory shape

**Files:**
- Modify: `src/bin/codex-account.rs`

- [ ] **Step 1: Add the routing memory structs**

Create a small persisted state keyed by account name with fields for:
- wins
- failures
- trust score
- last success timestamp
- last failure timestamp
- recent streak counters if needed

- [ ] **Step 2: Add load/save helpers**

Store the JSON under the global Codex cache directory so it works offline and stays machine-local.

### Task 2: Write the failing tests

**Files:**
- Modify: `src/bin/codex-account.rs`

- [ ] **Step 1: Write a failing test for ranking**

Prove that two otherwise-equal smart-resume candidates prefer the account with the better learned score.

- [ ] **Step 2: Write a failing test for updates**

Prove that a success increments trust and a failure decrements trust slowly, without flipping into wild swings.

- [ ] **Step 3: Run the focused tests to verify they fail**

Run:
- `cargo test --bin codex-account best_account_for_smart_resume_prefers_higher_learned_score_when_otherwise_equal`
- `cargo test --bin codex-account routing_memory_updates_scores_slowly`

Expected: FAIL before implementation.

### Task 3: Implement ranking integration

**Files:**
- Modify: `src/bin/codex-account.rs`

- [ ] **Step 1: Add learned score to picker rows**

Load the per-account memory during picker construction and attach a learned score to each row.

- [ ] **Step 2: Integrate learned score into ranking**

Use the learned score only after hard state/evidence checks so it cannot override `STOP`/blocked logic.

- [ ] **Step 3: Integrate into smart-resume**

Teach `pick_best_smart_resume_candidate(...)` to prefer higher learned trust when the normal state and quota ordering are otherwise close.

### Task 4: Learn from outcomes

**Files:**
- Modify: `src/bin/codex-account.rs`

- [ ] **Step 1: Update memory after launches**

Record a success when a launched Codex command exits `0`, and a failure otherwise.

- [ ] **Step 2: Keep updates conservative**

Use slow score changes and caps so a couple bad exits do not permanently poison an account.

### Task 5: Verify

**Files:**
- Modify: `src/bin/codex-account.rs`

- [ ] **Step 1: Run focused tests**

Run the two new tests plus nearby smart-resume regressions.

- [ ] **Step 2: Build the release binaries**

Run:
- `cargo build --release --bin codex-account --bin cdx --bin cdxr`

- [ ] **Step 3: Check the live board still works**

Run:
- `codex-account usage`

Expected: live board still renders and no routing regression is introduced.
