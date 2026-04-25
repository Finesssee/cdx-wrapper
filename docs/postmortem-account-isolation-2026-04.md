# Postmortem: Account Isolation Bug Chain

**Date:** April 2026  
**Component:** cdx-wrapper (Rust CLI toolkit for multi-account Codex management)  
**Severity:** High — cross-account state bleed, auth failures, login unreliability  
**Status:** Resolved; historical architecture notes superseded by the shared CLI-home auth-file-only runtime.

> Current runtime note: the old per-account managed `CODEX_HOME` repair described below is no longer the active architecture. `cdx` now uses one shared wrapper CLI home at `~/.codex-cli`, swaps only `~/.codex-cli/auth.json`, forces file auth, and uses identity-checked post-exit writeback plus pre-switch reconciliation. Desktop Codex.app remains on `~/.codex`.

---

## Summary Timeline

| # | Root Cause | Commit | Area |
|---|-----------|--------|------|
| RC1 | Bash 3.2 incompatible lowercase expansion | `3020835` | bin/codex-account (shell) |
| RC2 | Refreshed auth not persisted to account snapshot | `9a370d0` | src/v2/launch.rs |
| RC3 | Fresh reauth not reliably selected next | `9a370d0` | src/bin/cdx.rs |
| RC4 | Shared CODEX_HOME causing cross-account state bleed | `9a370d0` | Core architecture |
| RC5 | Stale shared state leftovers after architecture fix | `9a370d0` | src/v2/launch.rs |
| RC6 | Genuinely expired account tokens | N/A (not a wrapper bug) | External |

All six issues were discovered and fixed over a single hardening cycle. RC1–RC5 were wrapper bugs that masked each other; RC6 only became visible once the wrapper bugs were resolved.

---

## Root Cause Analysis

### RC1 — cdxlogin broken on macOS Bash 3.2

**Symptom:** `cdxlogin` failed silently or errored on macOS, which ships Bash 3.2 by default. Email normalization produced empty or incorrect values.

**Root Cause:** `bin/codex-account` used `${email,,}` (Bash 4+ lowercase expansion syntax), which is unsupported on Bash 3.2.

**Fix:** Replaced `${email,,}` with `$(echo "$email" | tr '[:upper:]' '[:lower:]')` for POSIX-portable lowercase conversion (`3020835`).

**Proof:** 7 shell compatibility tests validate that no Bash 4+ syntax patterns (`${var,,}`, `${var^^}`, etc.) appear in any shipped shell script.

---

### RC2 — Refreshed auth not written back to account snapshot

**Symptom:** Account worked on first launch but failed on subsequent launches with stale/invalid tokens, even though Codex had successfully refreshed them at runtime.

**Root Cause:** When Codex refreshed OAuth tokens during a session, the updated `auth.json` was written to the shared `~/.codex/auth.json`. The per-account snapshot was never updated, so the next launch restored the old (now-invalid) tokens.

**Fix:** Added post-exit auth writeback in `src/v2/launch.rs` to copy refreshed auth back to the account snapshot after each session. Includes an identity-aware guard that bails on mismatch to prevent writing one account's tokens into another's snapshot (`490841c`; current implementation is the shared CLI-home writeback path).

**Proof:** Auth writeback regression tests verify the round-trip. The identity guard (`490841c`) returns `Err` on account mismatch, preventing cross-account token contamination.

---

### RC3 — Fresh reauth not reliably selected next

**Symptom:** After running `cdxlogin`, the freshly authenticated account was not always the one selected for the next `cdx` invocation. A different "good enough" account could be chosen instead.

**Root Cause:** The selector scoring algorithm had no recency bias for fresh logins. Any account with valid-looking tokens could win the selection.

**Fix:** Added `preferred_recent_login_candidate()` in `src/bin/cdx.rs` with a 15-minute sticky window. Accounts authenticated within the last 15 minutes get priority in selection (`9a370d0`).

**Proof:** Selector sticky-window tests exercise the full `select_account` path, including scenarios where a genuinely higher-scoring competitor exists (`49a5c74`).

---

### RC4 — Shared runtime home causing cross-account state bleed

**Symptom:** Sessions, SQLite databases, and history from one account appeared in another account's context. Unpredictable behavior across account switches.

**Root Cause:** `CODEX_HOME` was set to a single shared directory (`~/.codex-cdx/`) for all accounts. All session state, databases, and history files were co-mingled.

**Fix at the time:** Made `CODEX_HOME` account-scoped: `~/.codex-cdx/{account_key}/`. That repair has since been replaced by the shared CLI-home auth-file-only design, so current launches set one wrapper-managed `CODEX_HOME` at `~/.codex-cli`.

**Proof:** 4 runtime isolation tests verify that `CODEX_HOME` is always account-scoped. Path guards reject any `CODEX_HOME` that resolves to the shared parent.

---

### RC5 — Stale shared state leftovers after architecture change

**Symptom:** After the RC4 fix moved to account-scoped homes, old top-level files (`sessions/`, `sqlite/`, `history.jsonl`) remained in the shared parent directory, causing confusion and potential fallback reads.

**Root Cause:** No migration or cleanup logic existed when the directory layout changed.

**Fix at the time:** Added stale-state detection for the managed-home migration. That diagnostic belonged to the old managed-home path and has been pruned from active runtime code with the rest of the per-account `CODEX_HOME` stack.

**Proof:** Stale-state detection tests (`99a1cae`) verify that leftover files are detected and that clean directories pass without warning.

---

### RC6 — Genuinely expired account tokens

**Symptom:** Some accounts still failed authentication even after all wrapper fixes were applied.

**Root Cause:** The tokens for these accounts were legitimately expired. This was not a wrapper bug but was previously masked by RC1–RC5 — operators couldn't distinguish "wrapper lost my auth" from "auth actually expired."

**Fix:** No code fix required. Users re-authenticated via `cdxlogin`. The wrapper now correctly surfaces the real expiration instead of masking it behind other failures.

**Proof:** With RC1–RC5 resolved, token expiration is reported clearly and can be addressed by normal re-authentication.

---

## Safeguards Added

All safeguards were implemented during a structured hardening mission. Test count increased from **304 → 330+**.

| Category | Count | Description |
|----------|-------|-------------|
| Shell compat tests | 7 | Validate no Bash 4+ syntax in shipped scripts |
| Auth writeback tests | multiple | Round-trip persistence + identity-aware JWT guard (bails on account_id mismatch) |
| Selector sticky-window tests | multiple | Full `select_account` path with competing candidates |
| Runtime isolation tests | 4 | Account-scoped `CODEX_HOME` enforcement for managed and explicit paths |
| Stale state detection | 1 function | Scans effective `CODEX_HOME` parent for leftover shared files |
| Cross-area integration tests | 2 | Full launch cycle; selector + writeback consistency |
| Test parallelism fix | 1 | Mutex-guarded env var mutations (`TEST_ENV_LOCK`) to prevent test interference |

---

## Lessons Learned

1. **Bugs hide bugs.** The six root causes formed a chain where each masked the next. RC4 (shared state bleed) was the core architecture flaw, but it was invisible while RC1–RC3 prevented accounts from even getting that far. RC6 (real expiration) was invisible while the wrapper itself was losing auth.

2. **macOS default shell matters.** Bash 3.2 is old but remains the macOS default. Any shell script in a cross-platform tool must avoid Bash 4+ features or explicitly require Bash 4+.

3. **Runtime home directories must be account-scoped from day one.** Sharing a single runtime directory across accounts is a fundamental isolation failure. Retrofitting isolation is harder than building it in.

4. **Auth writeback needs identity verification.** Simply copying `auth.json` back is not enough — the guard must verify the token's `account_id` matches the target snapshot to prevent cross-contamination.

5. **Hardening passes pay for themselves.** A structured pass with explicit root-cause enumeration, targeted regression tests, and cross-area integration tests caught interaction bugs that unit tests alone would miss.

6. **Test parallelism is a real concern.** Environment variable mutations in tests can interfere across threads. The `TEST_ENV_LOCK` mutex pattern prevents flaky failures that are hard to reproduce.
