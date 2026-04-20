//! Cross-area integration tests for cdx-wrapper hardening.
//!
//! These tests exercise full multi-step flows that span the accounts, launch, and selector
//! modules to verify that isolation invariants hold end-to-end.
//!
//! VAL-CROSS-001: Full launch cycle preserves isolation invariants.
//! VAL-CROSS-002: Selector + auth writeback consistency (same account selected and written back).

use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use cdx_wrapper::v2::{
    Env,
    accounts::discover_all,
    cliproxy::UsageSnapshot,
    launch::{activate_account, persist_runtime_auth, resolve_launch_codex_home},
    selector::{build_candidates, select_account},
};
use tempfile::TempDir;

// ── helpers ──────────────────────────────────────────────────────────────────

fn nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock drift")
        .as_nanos()
}

/// Build a test [`Env`] rooted inside `tmp`.
fn make_env(tmp: &TempDir, name: &str) -> Env {
    let base = tmp.path().join(name);
    let shared_codex_dir = base.join(".codex");
    let accounts_root = base.join(".codex-accounts");
    Env {
        shared_auth_file: shared_codex_dir.join("auth.json"),
        session_index_file: shared_codex_dir.join("session_index.jsonl"),
        session_pins_file: shared_codex_dir.join("cache/cdx-v2-session-pins.json"),
        activity_state_file: shared_codex_dir.join("cache/cdx-v2-activity.json"),
        process_state_file: shared_codex_dir.join("cache/cdx-v2-processes.json"),
        state_sqlite_file: shared_codex_dir.join("state_5.sqlite"),
        cliproxy_state_dir: base.join("cli-proxy-plus"),
        cliproxy_usage_snapshot: base.join("cli-proxy-plus/logs/codex-usage.latest.json"),
        round_robin_state_file: shared_codex_dir.join("cache/cdx-v2-round-robin.json"),
        base_home: base.clone(),
        accounts_root,
        shared_codex_dir,
    }
}

/// Create a minimal account fixture under `env.accounts_root / key`.
/// Returns the path of the account's auth file.
fn make_account(env: &Env, key: &str, auth_token: &str) {
    let account_dir = env.accounts_root.join(key);
    let codex_dir = account_dir.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create account codex dir");
    let auth_file = codex_dir.join("auth.json");
    fs::write(
        &auth_file,
        format!(r#"{{"tokens":{{"access_token":"{auth_token}"}}}}"#),
    )
    .expect("write account auth");
}

// ── VAL-CROSS-001 ─────────────────────────────────────────────────────────────

/// VAL-CROSS-001: Full launch cycle preserves isolation invariants.
///
/// Scenario:
///   1. Two mock accounts are created with distinct initial auth tokens.
///   2. discover_all finds both; build_candidates + select_account picks one.
///   3. The selected account is activated (shared auth updated).
///   4. resolve_launch_codex_home derives an account-scoped CODEX_HOME — must contain account key.
///   5. A simulated token refresh writes a new auth.json inside the managed CODEX_HOME.
///   6. persist_runtime_auth performs the real writeback step.
///   7. Invariants checked:
///      - CODEX_HOME path contains the selected account's key.
///      - The selected account's snapshot holds the refreshed token.
///      - The non-selected account's snapshot is unchanged.
///      - The two CODEX_HOME paths are disjoint (no shared state).
#[test]
fn test_full_launch_cycle_preserves_isolation_invariants() {
    let tmp = TempDir::new().expect("tempdir");
    let env = make_env(&tmp, &format!("cross-001-{}", nonce()));

    // 1. Create two accounts with distinct tokens.
    make_account(&env, "acme--alice", "token-alice-original");
    make_account(&env, "acme--bob", "token-bob-original");

    // 2. Discover all accounts and use real selector to pick one.
    let accounts = discover_all(&env).expect("discover_all");
    assert_eq!(accounts.len(), 2, "expected exactly two mock accounts");

    let snapshot = UsageSnapshot::default();
    let candidates = build_candidates(&env, accounts.clone(), &snapshot);
    let selected_candidate = select_account(&env, &candidates)
        .expect("select_account")
        .expect("at least one candidate");
    let account_a = &selected_candidate.account;

    // The other account (not selected).
    let other_key = accounts
        .iter()
        .find(|a| a.key != account_a.key)
        .expect("other account")
        .key
        .clone();

    // 3. Activate: copies account A's auth → shared auth.
    activate_account(&env, account_a).expect("activate_account");

    // Shared auth now reflects account A's original token.
    let initial_token = if account_a.key == "acme--alice" {
        "token-alice-original"
    } else {
        "token-bob-original"
    };
    let shared_auth_content = fs::read_to_string(&env.shared_auth_file).expect("read shared auth");
    assert!(
        shared_auth_content.contains(initial_token),
        "shared auth should contain selected account's token after activation; got: {shared_auth_content}"
    );

    // 4. Derive and validate CODEX_HOME for selected account using real production API.
    let codex_home_a = resolve_launch_codex_home(&env, &account_a.key)
        .expect("resolve_launch_codex_home")
        .expect("codex home path");
    assert!(
        codex_home_a
            .components()
            .any(|c| c.as_os_str() == account_a.key.as_str()),
        "CODEX_HOME {codex_home_a:?} must contain account key '{}'",
        account_a.key
    );

    // Derive CODEX_HOME for other account — must be distinct.
    let codex_home_b = resolve_launch_codex_home(&env, &other_key)
        .expect("resolve_launch_codex_home for other")
        .expect("other codex home");
    assert_ne!(
        codex_home_a, codex_home_b,
        "each account must have a distinct CODEX_HOME"
    );
    // Neither is a prefix of the other (no shared state root).
    assert!(
        !codex_home_a.starts_with(&codex_home_b) && !codex_home_b.starts_with(&codex_home_a),
        "CODEX_HOME paths must be fully disjoint"
    );

    // 5. Simulate token refresh: write a new auth.json inside selected account's CODEX_HOME.
    //
    // IMPORTANT: resolve_launch_codex_home creates auth.json in the managed home as a symlink
    // to the account snapshot.  Writing *through* that symlink would pre-mutate the account
    // snapshot and make persist_runtime_auth a no-op — the assertions would then pass even if
    // persist_runtime_auth were removed.
    //
    // Instead, we remove the symlink and create a real runtime-local auth file.  Now the
    // account snapshot still holds the original token, so only persist_runtime_auth can
    // produce the refreshed token in the snapshot — meaning the assertions below would fail
    // if persist_runtime_auth were broken or removed.
    let refreshed_token = "token-selected-refreshed";
    let runtime_auth = codex_home_a.join("auth.json");
    if runtime_auth.is_symlink() || runtime_auth.exists() {
        fs::remove_file(&runtime_auth).expect("remove auth symlink/file before writing real file");
    }
    fs::write(
        &runtime_auth,
        format!(r#"{{"tokens":{{"access_token":"{refreshed_token}"}}}}"#),
    )
    .expect("write refreshed runtime auth as real file");

    // 6. Call real persist_runtime_auth instead of simulate_writeback.
    persist_runtime_auth(&env, &account_a.key, Some(&codex_home_a)).expect("persist_runtime_auth");

    // 7a. Selected account's snapshot holds the refreshed token.
    let selected_snapshot = fs::read_to_string(
        env.accounts_root
            .join(&account_a.key)
            .join(".codex/auth.json"),
    )
    .expect("read selected account auth after writeback");
    assert!(
        selected_snapshot.contains(refreshed_token),
        "selected account snapshot must hold refreshed token; got: {selected_snapshot}"
    );

    // 7b. Other account's snapshot is unchanged.
    let other_initial_token = if other_key == "acme--alice" {
        "token-alice-original"
    } else {
        "token-bob-original"
    };
    let other_snapshot =
        fs::read_to_string(env.accounts_root.join(&other_key).join(".codex/auth.json"))
            .expect("read other account auth");
    assert!(
        other_snapshot.contains(other_initial_token),
        "other account snapshot must be untouched; got: {other_snapshot}"
    );

    // 7c. Other account's CODEX_HOME has no files written by A's run.
    if codex_home_b.exists() {
        let b_auth = codex_home_b.join("auth.json");
        if b_auth.exists() {
            let b_auth_content = if b_auth.is_symlink() {
                let target = fs::read_link(&b_auth).expect("read b auth link");
                fs::read_to_string(target).expect("read b auth via link")
            } else {
                fs::read_to_string(&b_auth).expect("read b runtime auth")
            };
            assert!(
                !b_auth_content.contains(refreshed_token),
                "other account's CODEX_HOME must not contain selected account's refreshed token; got: {b_auth_content}"
            );
        }
    }
}

// ── VAL-CROSS-002 ─────────────────────────────────────────────────────────────

/// VAL-CROSS-002: Selector + auth writeback consistency.
///
/// The account selected by build_candidates + select_account is the same account whose
/// snapshot receives the auth writeback via persist_runtime_auth — no identity drift
/// between selection and persistence.
///
/// Scenario:
///   1. Two mock accounts created.
///   2. Real selector (build_candidates + select_account) picks one.
///   3. The selected account is activated.
///   4. A refreshed auth token is placed in the selected account's CODEX_HOME.
///   5. persist_runtime_auth performs the writeback.
///   6. Invariants checked:
///      - The account whose snapshot was updated is exactly the account that was selected.
///      - The other account's snapshot does NOT receive the writeback.
#[test]
fn test_selector_writeback_targets_same_account() {
    let tmp = TempDir::new().expect("tempdir");
    let env = make_env(&tmp, &format!("cross-002-{}", nonce()));

    // 1. Create two accounts.
    make_account(&env, "corp--charlie", "token-charlie-original");
    make_account(&env, "corp--diana", "token-diana-original");

    let accounts = discover_all(&env).expect("discover_all");
    assert_eq!(accounts.len(), 2, "expected exactly two mock accounts");

    // 2. Use real selector to pick an account (instead of accounts.iter().find(...)).
    let snapshot = UsageSnapshot::default();
    let candidates = build_candidates(&env, accounts.clone(), &snapshot);
    let selected_candidate = select_account(&env, &candidates)
        .expect("select_account")
        .expect("at least one candidate");
    let selected_key = selected_candidate.account.key.clone();

    // 3. Activate selected account.
    activate_account(&env, &selected_candidate.account).expect("activate");

    // Verify activation wrote the correct account to shared auth.
    let expected_initial = if selected_key == "corp--charlie" {
        "token-charlie-original"
    } else {
        "token-diana-original"
    };
    let shared = fs::read_to_string(&env.shared_auth_file).expect("read shared auth");
    assert!(
        shared.contains(expected_initial),
        "shared auth must reflect the selected account; got: {shared}"
    );

    // 4. Use resolve_launch_codex_home to get the real CODEX_HOME for selected account.
    let codex_home = resolve_launch_codex_home(&env, &selected_key)
        .expect("resolve_launch_codex_home")
        .expect("codex home");

    // Write refreshed token as a real runtime-local file (not via the symlink target).
    //
    // resolve_launch_codex_home creates auth.json in the managed CODEX_HOME as a symlink to
    // the account snapshot.  Writing through that symlink pre-mutates the snapshot, so
    // persist_runtime_auth would be a no-op and the test would not catch regressions.
    //
    // Fix: remove the symlink and write a genuinely separate runtime-local file, so that
    // persist_runtime_auth is the sole mechanism that propagates the refreshed token to the
    // account snapshot.  The assertions below then fail if persist_runtime_auth is removed.
    let refreshed_token = "token-selected-account-refreshed";
    let runtime_auth = codex_home.join("auth.json");
    if runtime_auth.is_symlink() || runtime_auth.exists() {
        fs::remove_file(&runtime_auth).expect("remove auth symlink/file before writing real file");
    }
    fs::write(
        &runtime_auth,
        format!(r#"{{"tokens":{{"access_token":"{refreshed_token}"}}}}"#),
    )
    .expect("write refreshed auth as real file");

    // 5. Call real persist_runtime_auth.
    persist_runtime_auth(&env, &selected_key, Some(&codex_home)).expect("persist_runtime_auth");

    // 6a. The selected account's snapshot holds the refreshed token.
    let selected_snapshot = fs::read_to_string(
        env.accounts_root
            .join(&selected_key)
            .join(".codex/auth.json"),
    )
    .expect("read selected snapshot after writeback");
    assert!(
        selected_snapshot.contains(refreshed_token),
        "selected account's snapshot must receive writeback; got: {selected_snapshot}"
    );

    // 6b. The other account's snapshot is untouched.
    let other_key = accounts
        .iter()
        .find(|a| a.key != selected_key)
        .expect("other account")
        .key
        .clone();
    let other_initial = if other_key == "corp--charlie" {
        "token-charlie-original"
    } else {
        "token-diana-original"
    };
    let other_snapshot =
        fs::read_to_string(env.accounts_root.join(&other_key).join(".codex/auth.json"))
            .expect("read other account snapshot");
    assert!(
        other_snapshot.contains(other_initial),
        "non-selected account's snapshot must not be modified; got: {other_snapshot}"
    );

    // 6c. Explicit identity consistency: the key used for writeback matches the key selected.
    // We verify this by asserting that only the selected account's snapshot changed and
    // the selected_key matches the account we activated.
    assert!(
        !selected_snapshot.contains(expected_initial),
        "selected snapshot must have the refreshed token, not the original"
    );
    assert!(
        other_snapshot.contains(other_initial),
        "other account snapshot must still have its original token"
    );
}
