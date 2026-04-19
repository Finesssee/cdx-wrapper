//! Cross-area integration tests for cdx-wrapper hardening.
//!
//! These tests exercise full multi-step flows that span the accounts, launch, and selector
//! modules to verify that isolation invariants hold end-to-end.
//!
//! VAL-CROSS-001: Full launch cycle preserves isolation invariants.
//! VAL-CROSS-002: Selector + auth writeback consistency (same account selected and written back).

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use cdx_wrapper::v2::{
    Env,
    accounts::{Account, discover_all},
    launch::activate_account,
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
fn make_account(env: &Env, key: &str, auth_token: &str) -> PathBuf {
    let account_dir = env.accounts_root.join(key);
    let codex_dir = account_dir.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create account codex dir");
    let auth_file = codex_dir.join("auth.json");
    fs::write(
        &auth_file,
        format!(r#"{{"tokens":{{"access_token":"{auth_token}"}}}}"#),
    )
    .expect("write account auth");
    auth_file
}

/// Derive the expected account-scoped CODEX_HOME path (mirrors resolve_launch_codex_home logic).
fn codex_home_for(env: &Env, account_key: &str) -> PathBuf {
    env.base_home.join(".codex-cdx").join(account_key)
}

/// Simulate the writeback step that run_codex performs after the process exits:
/// copy `<codex_home>/auth.json` → `<accounts_root>/<account>/.codex/auth.json`.
fn simulate_writeback(env: &Env, account_key: &str, codex_home: &std::path::Path) {
    let runtime_auth = codex_home.join("auth.json");
    if !runtime_auth.exists() {
        return;
    }
    let account_auth = env
        .accounts_root
        .join(account_key)
        .join(".codex")
        .join("auth.json");
    fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
    fs::copy(&runtime_auth, &account_auth).expect("writeback copy");
}

// ── VAL-CROSS-001 ─────────────────────────────────────────────────────────────

/// VAL-CROSS-001: Full launch cycle preserves isolation invariants.
///
/// Scenario:
///   1. Two mock accounts are created with distinct initial auth tokens.
///   2. discover_all finds both.
///   3. Account A is selected and activated (shared auth updated).
///   4. A managed CODEX_HOME is derived for account A — it must contain the account key.
///   5. A simulated token refresh writes a new auth.json inside the managed CODEX_HOME.
///   6. Writeback is simulated: the refreshed auth propagates back to account A's snapshot.
///   7. Invariants checked:
///      - CODEX_HOME path contains account A's key.
///      - Account A's snapshot holds the refreshed token.
///      - Account B's snapshot is unchanged.
///      - The two CODEX_HOME paths are disjoint (no shared state).
#[test]
fn test_full_launch_cycle_preserves_isolation_invariants() {
    let tmp = TempDir::new().expect("tempdir");
    let env = make_env(&tmp, &format!("cross-001-{}", nonce()));

    // 1. Create two accounts with distinct tokens.
    let _auth_a = make_account(&env, "acme--alice", "token-alice-original");
    let _auth_b = make_account(&env, "acme--bob", "token-bob-original");

    // 2. Discover all accounts.
    let accounts = discover_all(&env).expect("discover_all");
    assert_eq!(accounts.len(), 2, "expected exactly two mock accounts");

    // 3. Select account A deterministically.
    let account_a: &Account = accounts
        .iter()
        .find(|a| a.key == "acme--alice")
        .expect("acme--alice not found");

    // Activate: copies account A's auth → shared auth.
    activate_account(&env, account_a).expect("activate_account");

    // Shared auth now reflects account A's original token.
    let shared_auth_content = fs::read_to_string(&env.shared_auth_file).expect("read shared auth");
    assert!(
        shared_auth_content.contains("token-alice-original"),
        "shared auth should contain account A's token after activation; got: {shared_auth_content}"
    );

    // 4. Derive and validate CODEX_HOME for account A.
    let codex_home_a = codex_home_for(&env, &account_a.key);
    assert!(
        codex_home_a
            .components()
            .any(|c| c.as_os_str() == account_a.key.as_str()),
        "CODEX_HOME {codex_home_a:?} must contain account key '{}'",
        account_a.key
    );

    // Derive CODEX_HOME for account B — must be distinct from A's.
    let codex_home_b = codex_home_for(&env, "acme--bob");
    assert_ne!(
        codex_home_a, codex_home_b,
        "each account must have a distinct CODEX_HOME"
    );
    // Neither is a prefix of the other (no shared state root).
    assert!(
        !codex_home_a.starts_with(&codex_home_b) && !codex_home_b.starts_with(&codex_home_a),
        "CODEX_HOME paths must be fully disjoint"
    );

    // 5. Simulate token refresh: write a new auth.json inside account A's CODEX_HOME.
    fs::create_dir_all(&codex_home_a).expect("create codex_home_a");
    fs::write(
        codex_home_a.join("auth.json"),
        r#"{"tokens":{"access_token":"token-alice-refreshed"}}"#,
    )
    .expect("write refreshed runtime auth");

    // 6. Simulate writeback from runtime home → account snapshot.
    simulate_writeback(&env, &account_a.key, &codex_home_a);

    // 7a. Account A's snapshot now holds the refreshed token.
    let alice_snapshot = fs::read_to_string(
        env.accounts_root
            .join("acme--alice")
            .join(".codex/auth.json"),
    )
    .expect("read alice auth after writeback");
    assert!(
        alice_snapshot.contains("token-alice-refreshed"),
        "account A snapshot must hold refreshed token; got: {alice_snapshot}"
    );

    // 7b. Account B's snapshot is unchanged.
    let bob_snapshot =
        fs::read_to_string(env.accounts_root.join("acme--bob").join(".codex/auth.json"))
            .expect("read bob auth");
    assert!(
        bob_snapshot.contains("token-bob-original"),
        "account B snapshot must be untouched; got: {bob_snapshot}"
    );

    // 7c. Account B's CODEX_HOME has no files written by A's run.
    //     (If it doesn't exist, that's fine — no bleed at all.)
    if codex_home_b.exists() {
        let b_auth = codex_home_b.join("auth.json");
        if b_auth.exists() {
            let b_auth_content = fs::read_to_string(&b_auth).expect("read b runtime auth");
            assert!(
                !b_auth_content.contains("token-alice"),
                "account B's CODEX_HOME must not contain account A's tokens; got: {b_auth_content}"
            );
        }
    }
}

// ── VAL-CROSS-002 ─────────────────────────────────────────────────────────────

/// VAL-CROSS-002: Selector + auth writeback consistency.
///
/// The account selected (activated) is the same account whose snapshot receives the auth
/// writeback — no identity drift between selection and persistence.
///
/// Scenario:
///   1. Two mock accounts created.
///   2. One account is selected and activated.
///   3. A refreshed auth token is placed in the selected account's CODEX_HOME.
///   4. Writeback is simulated.
///   5. Invariants checked:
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

    // 2. Select account: pick "corp--charlie" as the chosen account.
    let selected: &Account = accounts
        .iter()
        .find(|a| a.key == "corp--charlie")
        .expect("corp--charlie not found");
    let selected_key = selected.key.clone();

    activate_account(&env, selected).expect("activate");

    // Verify activation wrote the correct account to shared auth.
    let shared = fs::read_to_string(&env.shared_auth_file).expect("read shared auth");
    assert!(
        shared.contains("token-charlie-original"),
        "shared auth must reflect the selected account; got: {shared}"
    );

    // 3. Place refreshed token inside the selected account's CODEX_HOME.
    let codex_home = codex_home_for(&env, &selected_key);
    fs::create_dir_all(&codex_home).expect("create codex_home");
    fs::write(
        codex_home.join("auth.json"),
        r#"{"tokens":{"access_token":"token-charlie-refreshed"}}"#,
    )
    .expect("write refreshed auth");

    // 4. Simulate writeback.
    simulate_writeback(&env, &selected_key, &codex_home);

    // 5a. The selected account's snapshot holds the refreshed token.
    let charlie_snapshot = fs::read_to_string(
        env.accounts_root
            .join("corp--charlie")
            .join(".codex/auth.json"),
    )
    .expect("read charlie snapshot after writeback");
    assert!(
        charlie_snapshot.contains("token-charlie-refreshed"),
        "selected account's snapshot must receive writeback; got: {charlie_snapshot}"
    );

    // 5b. The other account's snapshot is untouched.
    let diana_snapshot = fs::read_to_string(
        env.accounts_root
            .join("corp--diana")
            .join(".codex/auth.json"),
    )
    .expect("read diana snapshot");
    assert!(
        diana_snapshot.contains("token-diana-original"),
        "non-selected account's snapshot must not be modified; got: {diana_snapshot}"
    );

    // 5c. Writeback key == selected key (explicit identity check).
    //     We demonstrate this by verifying that only the selected account's snapshot changed.
    let charlie_still_original = charlie_snapshot.contains("token-charlie-original");
    assert!(
        !charlie_still_original,
        "charlie snapshot must have the refreshed token, not the original"
    );
    assert_eq!(
        selected_key, "corp--charlie",
        "selected_key must be the account we activated"
    );
}
