use super::*;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::time::{SystemTime, UNIX_EPOCH};

fn auth(email: &str, account_id: &str, user_id: &str) -> Value {
    json!({
        "auth_mode": "chatgpt",
        "tokens": {"id_token": "header.payload.sig"},
        "agent_identity": {
            "email": email,
            "account_id": account_id,
            "chatgpt_user_id": user_id
        }
    })
}

fn auth_with_workspace(
    email: &str,
    account_id: &str,
    user_id: &str,
    workspace_key: &str,
    workspace_title: &str,
) -> Value {
    json!({
        "auth_mode": "chatgpt",
        "tokens": {"id_token": "header.payload.sig"},
        "agent_identity": {
            "email": email,
            "account_id": account_id,
            "chatgpt_user_id": user_id,
            "workspace_key": workspace_key,
            "workspace_title": workspace_title
        }
    })
}

fn test_env(name: &str) -> Env {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock drift")
        .as_nanos();
    let base = std::env::temp_dir().join(format!("cdx-v2-login-{name}-{nonce}"));
    Env {
        base_home: base.clone(),
        accounts_root: base.join(".codex-accounts"),
        shared_codex_dir: base.join(".codex-cli"),
        shared_auth_file: base.join(".codex-cli/auth.json"),
        session_index_file: base.join(".codex-cli/session_index.jsonl"),
    }
}

#[cfg(unix)]
fn write_executable(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, body).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

fn restore_env(key: &str, value: Option<std::ffi::OsString>) {
    match value {
        Some(value) => unsafe {
            std::env::set_var(key, value);
        },
        None => unsafe {
            std::env::remove_var(key);
        },
    }
}

#[test]
fn label_normalization_rejects_unsafe_labels() {
    assert_eq!(
        resolve_label(
            None,
            &auth_identity(&auth("Alice Work@example.com", "", ""))
        )
        .unwrap(),
        "alice-work"
    );
    assert!(resolve_label(Some("../alice"), &auth_identity(&auth("", "", ""))).is_err());
    assert_eq!(normalize_label("../alice"), "alice");
    assert!(validate_strict_label(".alice").is_err());
    assert!(validate_strict_label("alice/bob").is_err());
    assert!(validate_strict_label("alice\\bob").is_err());
    assert!(validate_strict_label("alice bob").is_err());
}

#[test]
fn auth_identity_uses_agent_identity_fields() {
    let identity = auth_identity(&auth_with_workspace(
        "Alice@Example.COM",
        "acct_123",
        "user_456",
        "org:org-alpha",
        "Personal",
    ));
    assert_eq!(identity.email.as_deref(), Some("alice@example.com"));
    assert_eq!(identity.account_id.as_deref(), Some("acct_123"));
    assert_eq!(identity.chatgpt_user_id.as_deref(), Some("user_456"));
    assert_eq!(identity.workspace_key.as_deref(), Some("org:org-alpha"));
    assert_eq!(identity.workspace_title.as_deref(), Some("Personal"));
}

#[test]
fn same_login_identity_ignores_refreshed_token_fingerprint() {
    let mut left = auth_identity(&auth("alice@example.com", "acct_123", "user_456"));
    let mut right = left.clone();
    left.fingerprint = "fnv64:left".to_string();
    right.fingerprint = "fnv64:right".to_string();
    assert!(same_login_identity(&left, &right));
    right.chatgpt_user_id = Some("user-other".to_string());
    assert!(!same_login_identity(&left, &right));
}

#[test]
fn same_login_identity_distinguishes_known_workspaces() {
    let left = auth_identity(&auth_with_workspace(
        "same@example.com",
        "acct_123",
        "user_456",
        "org:org-alpha",
        "Alpha",
    ));
    let right = auth_identity(&auth_with_workspace(
        "same@example.com",
        "acct_123",
        "user_456",
        "org:org-beta",
        "Beta",
    ));

    assert!(!same_login_identity(&left, &right));
}

#[test]
fn same_login_identity_distinguishes_conflicting_account_ids() {
    let left = auth_identity(&auth(
        "chatgpt.com.p2063@southernwind.xyz",
        "acct-paid",
        "user-same",
    ));
    let right = auth_identity(&auth(
        "chatgpt.com.p2063@southernwind.xyz",
        "acct-free",
        "user-same",
    ));

    assert!(!same_login_identity(&left, &right));
}

#[test]
fn auth_expired_reauth_allows_same_email_workspace_with_rotated_account_id() {
    let existing = auth_identity(&auth_with_workspace(
        "chatgpt.com.p2063@southernwind.xyz",
        "acct-old",
        "user-same",
        "org:org-alpha",
        "Personal",
    ));
    let fresh = auth_identity(&auth_with_workspace(
        "chatgpt.com.p2063@southernwind.xyz",
        "acct-new",
        "user-same",
        "org:org-alpha",
        "Personal",
    ));
    let metadata = AccountMetadata {
        email: "chatgpt.com.p2063@southernwind.xyz".to_string(),
        lane_key: "team".to_string(),
        workspace_key: "org:org-alpha".to_string(),
        quarantine_reason: "auth_expired".to_string(),
        ..AccountMetadata::default()
    };
    let plan = LoginPlan {
        plan_type: "team".to_string(),
        lane_key: "team".to_string(),
        email: Some("chatgpt.com.p2063@southernwind.xyz".to_string()),
    };

    assert!(!same_login_identity(&existing, &fresh));
    assert!(auth_expired_reauth_matches(
        &existing, &fresh, &metadata, &plan
    ));
}

#[test]
fn auth_expired_reauth_allows_same_workspace_that_became_free() {
    let existing = auth_identity(&auth_with_workspace(
        "chatgpt.com.p2063@southernwind.xyz",
        "acct-old",
        "user-same",
        "org:org-alpha",
        "Personal",
    ));
    let fresh = auth_identity(&auth_with_workspace(
        "chatgpt.com.p2063@southernwind.xyz",
        "acct-free",
        "user-same",
        "org:org-alpha",
        "Personal",
    ));
    let metadata = AccountMetadata {
        email: "chatgpt.com.p2063@southernwind.xyz".to_string(),
        lane_key: "plus".to_string(),
        workspace_key: "org:org-alpha".to_string(),
        quarantine_reason: "auth_expired".to_string(),
        ..AccountMetadata::default()
    };
    let plan = LoginPlan {
        plan_type: "free".to_string(),
        lane_key: "free".to_string(),
        email: Some("chatgpt.com.p2063@southernwind.xyz".to_string()),
    };

    assert!(auth_expired_reauth_matches(
        &existing, &fresh, &metadata, &plan
    ));
}

#[test]
fn auth_expired_reauth_rejects_different_workspace() {
    let existing = auth_identity(&auth_with_workspace(
        "chatgpt.com.p2063@southernwind.xyz",
        "acct-old",
        "user-same",
        "org:org-alpha",
        "Personal",
    ));
    let fresh = auth_identity(&auth_with_workspace(
        "chatgpt.com.p2063@southernwind.xyz",
        "acct-new",
        "user-same",
        "org:org-beta",
        "Work",
    ));
    let metadata = AccountMetadata {
        email: "chatgpt.com.p2063@southernwind.xyz".to_string(),
        lane_key: "team".to_string(),
        workspace_key: "org:org-alpha".to_string(),
        quarantine_reason: "auth_expired".to_string(),
        ..AccountMetadata::default()
    };
    let plan = LoginPlan {
        plan_type: "team".to_string(),
        lane_key: "team".to_string(),
        email: Some("chatgpt.com.p2063@southernwind.xyz".to_string()),
    };

    assert!(!auth_expired_reauth_matches(
        &existing, &fresh, &metadata, &plan
    ));
}

#[test]
fn resolve_account_label_scopes_auto_collision_by_workspace() {
    let env = test_env("workspace-collision");
    let base_auth = auth_with_workspace(
        "chatgpt.com.p2063@southernwind.xyz",
        "acct_123",
        "user_456",
        "org:org-alpha",
        "Alpha",
    );
    let base_account = env.accounts_root.join("chatgpt-com-p2063/.codex/auth.json");
    fs::create_dir_all(base_account.parent().unwrap()).unwrap();
    fs::write(&base_account, serde_json::to_vec(&base_auth).unwrap()).unwrap();

    let next_identity = auth_identity(&auth_with_workspace(
        "chatgpt.com.p2063@southernwind.xyz",
        "acct_123",
        "user_456",
        "org:org-beta",
        "Beta",
    ));
    let label = resolve_account_label(
        &env,
        None,
        &next_identity,
        &LoginPlan {
            plan_type: "team".to_string(),
            lane_key: "team".to_string(),
            email: Some("chatgpt.com.p2063@southernwind.xyz".to_string()),
        },
    )
    .unwrap();

    assert_eq!(label, "chatgpt-com-p2063-team-beta-org-g-beta");
}

#[test]
fn resolve_account_label_scopes_same_email_conflicting_account_id() {
    let env = test_env("same-email-account-collision");
    let base_auth = auth(
        "chatgpt.com.p2063@southernwind.xyz",
        "acct-paid",
        "user-same",
    );
    let base_account = env.accounts_root.join("chatgpt-com-p2063/.codex/auth.json");
    fs::create_dir_all(base_account.parent().unwrap()).unwrap();
    fs::write(&base_account, serde_json::to_vec(&base_auth).unwrap()).unwrap();

    let next_identity = auth_identity(&auth(
        "chatgpt.com.p2063@southernwind.xyz",
        "acct-free",
        "user-same",
    ));
    let label = resolve_account_label(
        &env,
        None,
        &next_identity,
        &LoginPlan {
            plan_type: "free".to_string(),
            lane_key: "free".to_string(),
            email: Some("chatgpt.com.p2063@southernwind.xyz".to_string()),
        },
    )
    .unwrap();

    assert_eq!(label, "chatgpt-com-p2063-free");
}

#[test]
#[cfg(unix)]
fn create_temp_login_home_is_private_on_unix() {
    let env = test_env("private-home");
    let dir = create_temp_login_home(&env).unwrap();
    assert_eq!(
        fs::metadata(dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn cleanup_temp_login_home_removes_non_empty_tree() {
    let env = test_env("cleanup");
    let dir = env.base_home.join("login-temp");
    fs::create_dir_all(dir.join(".tmp/plugins-clone")).unwrap();
    fs::write(dir.join("state_5.sqlite-wal"), "wal").unwrap();
    fs::write(dir.join(".tmp/plugins-clone/file"), "plugin").unwrap();

    cleanup_temp_login_home(&dir).unwrap();

    assert!(!dir.exists());
}

#[test]
fn cleanup_temp_login_home_allows_missing_path() {
    let env = test_env("cleanup-missing");
    cleanup_temp_login_home(&env.base_home.join("missing")).unwrap();
}

#[test]
#[cfg(unix)]
fn run_login_success_captures_temp_auth_and_activates_shared_auth() {
    let _guard = crate::TEST_ENV_LOCK
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    let env = test_env("success");
    fs::create_dir_all(&env.shared_codex_dir).unwrap();
    fs::write(
        &env.shared_auth_file,
        "{\"agent_identity\":{\"account_id\":\"previous\"},\"tokens\":{\"refresh_token\":\"old\"}}\n",
    )
    .unwrap();
    let fake_codex = env.base_home.join("fake-bin").join("codex");
    let capture = env.base_home.join("capture.txt");
    let fake_codex_body = r#"#!/bin/sh
set -eu
if [ "${CODEX_HOME:-}" = "" ]; then echo missing-codex-home >&2; exit 2; fi
printf '%s\n' "$*" | grep 'cli_auth_credentials_store="file"' >/dev/null || { echo missing-file-auth >&2; exit 3; }
if [ "${OPENAI_API_KEY+x}" = x ]; then echo leaked-openai-key >&2; exit 4; fi
if [ "${*#*app-server}" != "$*" ]; then
  while IFS= read -r line; do
    case "$line" in
      *'"method":"initialize"'*) printf '%s\n' '{"id":1,"result":{}}' ;;
      *'"method":"account/read"'*) printf '%s\n' '{"id":2,"result":{"account":{"type":"chatgpt","email":"alice@example.com","planType":"pro"}}}' ;;
      *'"method":"account/rateLimits/read"'*) printf '%s\n' '{"id":3,"result":{"rateLimitsByLimitId":{"codex":{"limitId":"codex","planType":"pro","primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1775167629}}}}}' ;;
    esac
  done
  exit 0
fi
printf '%s\n' "$*" | grep 'login' >/dev/null || { echo missing-login >&2; exit 3; }
printf '%s\n' "$*" | grep -- '--browser' >/dev/null || { echo missing-browser >&2; exit 3; }
printf '%s\n' "$CODEX_HOME" > __CAPTURE__
printf '%s\n' '{"auth_mode":"chatgpt","agent_identity":{"email":"Alice@example.com","account_id":"acct-alice","chatgpt_user_id":"user-alice"},"tokens":{"refresh_token":"new"}}' > "$CODEX_HOME/auth.json"
"#
    .replace("__CAPTURE__", &capture.display().to_string());
    write_executable(&fake_codex, &fake_codex_body);
    let original_real_codex_bin = std::env::var_os("REAL_CODEX_BIN");
    let original_openai_api_key = std::env::var_os("OPENAI_API_KEY");
    let original_codex_home = std::env::var_os("CODEX_HOME");
    unsafe {
        std::env::set_var("REAL_CODEX_BIN", &fake_codex);
        std::env::set_var("OPENAI_API_KEY", "must-not-leak");
        std::env::set_var("CODEX_HOME", env.base_home.join("ambient"));
    }
    let result = run_login(
        &env,
        LoginOptions {
            account_label: Some("alice".to_string()),
            replace: false,
            manual_callback: false,
            codex_login_args: vec!["--browser".to_string()],
        },
    );
    restore_env("REAL_CODEX_BIN", original_real_codex_bin);
    restore_env("OPENAI_API_KEY", original_openai_api_key);
    restore_env("CODEX_HOME", original_codex_home);

    let result = result.unwrap();
    assert_eq!(result.account, "alice");
    assert!(result.created);
    let account_auth = env.accounts_root.join("alice/.codex/auth.json");
    assert_eq!(
        fs::read_to_string(&account_auth).unwrap(),
        fs::read_to_string(&env.shared_auth_file).unwrap()
    );
    assert!(
        fs::read_to_string(&account_auth)
            .unwrap()
            .contains("acct-alice")
    );
    let metadata = fs::read_to_string(env.accounts_root.join("alice/.codex-account.json")).unwrap();
    assert!(metadata.contains("\"auth_source\": \"fresh_login\""));
    assert!(metadata.contains("\"identity_key\": \"account:acct-alice\""));
    assert!(metadata.contains("\"lane_key\": \"plus\""));
    assert!(metadata.contains("\"last_known_plan_type\": \"pro\""));
    assert!(!metadata.contains("refresh_token"));
    let temp_home = fs::read_to_string(capture).unwrap();
    assert!(
        !Path::new(temp_home.trim()).exists(),
        "temporary CODEX_HOME should be removed after successful login"
    );
    assert!(!env.accounts_root.join(".lock").exists());
}

#[test]
#[cfg(unix)]
fn run_login_saves_free_tier_as_quarantined_without_activating() {
    let _guard = crate::TEST_ENV_LOCK
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    let env = test_env("free-plan");
    fs::create_dir_all(&env.shared_codex_dir).unwrap();
    fs::write(
        &env.shared_auth_file,
        "{\"agent_identity\":{\"account_id\":\"previous\"},\"tokens\":{\"refresh_token\":\"old\"}}\n",
    )
    .unwrap();
    let fake_codex = env.base_home.join("fake-bin").join("codex");
    write_executable(
        &fake_codex,
        r#"#!/bin/sh
set -eu
if [ "${*#*app-server}" != "$*" ]; then
  while IFS= read -r line; do
    case "$line" in
      *'"method":"initialize"'*) printf '%s\n' '{"id":1,"result":{}}' ;;
      *'"method":"account/read"'*) printf '%s\n' '{"id":2,"result":{"account":{"type":"chatgpt","email":"free@example.com","planType":"free"}}}' ;;
      *'"method":"account/rateLimits/read"'*) printf '%s\n' '{"id":3,"result":{"rateLimitsByLimitId":{"codex":{"limitId":"codex","planType":"free","primary":{"usedPercent":0,"windowDurationMins":300,"resetsAt":1775167629}}}}}' ;;
    esac
  done
  exit 0
fi
printf '%s\n' '{"auth_mode":"chatgpt","agent_identity":{"email":"free@example.com","account_id":"acct-free","chatgpt_user_id":"user-free"},"tokens":{"refresh_token":"new"}}' > "$CODEX_HOME/auth.json"
"#,
    );
    let original_real_codex_bin = std::env::var_os("REAL_CODEX_BIN");
    unsafe {
        std::env::set_var("REAL_CODEX_BIN", &fake_codex);
    }
    let result = run_login(&env, LoginOptions::default());
    restore_env("REAL_CODEX_BIN", original_real_codex_bin);

    let result = result.unwrap();
    assert_eq!(result.account, "free");
    assert_eq!(result.quarantined.as_deref(), Some("free_plan"));
    assert_eq!(
        fs::read_to_string(&env.shared_auth_file).unwrap(),
        "{\"agent_identity\":{\"account_id\":\"previous\"},\"tokens\":{\"refresh_token\":\"old\"}}\n"
    );
    assert!(env.accounts_root.join("free/.codex/auth.json").exists());
    let metadata = fs::read_to_string(env.accounts_root.join("free/.codex-account.json")).unwrap();
    assert!(metadata.contains(r#""lane_key": "free""#));
    assert!(metadata.contains(r#""quarantine_reason": "free_plan""#));
    assert!(!env.accounts_root.join(".lock").exists());
}

#[test]
fn manual_callback_prepare_uses_default_oauth_shape() {
    let _guard = crate::TEST_ENV_LOCK
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    let original_no_browser = std::env::var_os("CDX_NO_BROWSER");
    unsafe {
        std::env::set_var("CDX_NO_BROWSER", "1");
    }
    let prepared = manual_callback_prepare().unwrap();
    restore_env("CDX_NO_BROWSER", original_no_browser);
    let auth_url = prepared
        .get("auth_url")
        .and_then(Value::as_str)
        .expect("auth_url");
    assert!(auth_url.starts_with("https://auth.openai.com/oauth/authorize?"));
    assert!(auth_url.contains("client_id=app_EMoamEEZ73f0CkXaXp7hrann"));
    assert!(auth_url.contains("code_challenge_method=S256"));
    assert!(auth_url.contains("codex_cli_simplified_flow=true"));
    assert!(prepared.get("state").and_then(Value::as_str).is_some());
    assert!(
        prepared
            .get("code_verifier")
            .and_then(Value::as_str)
            .is_some()
    );
}

#[test]
#[cfg(unix)]
fn run_login_failure_leaves_shared_auth_untouched() {
    let _guard = crate::TEST_ENV_LOCK
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    let env = test_env("failure");
    fs::create_dir_all(&env.shared_codex_dir).unwrap();
    fs::write(
        &env.shared_auth_file,
        "{\"agent_identity\":{\"account_id\":\"previous\"},\"tokens\":{\"refresh_token\":\"old\"}}\n",
    )
    .unwrap();
    let fake_codex = env.base_home.join("fake-bin").join("codex");
    write_executable(
        &fake_codex,
        "#!/bin/sh\nset -eu\nprintf '%s\n' '{\"auth_mode\":\"chatgpt\",\"tokens\":{\"refresh_token\":\"new\"}}' > \"$CODEX_HOME/auth.json\"\nexit 17\n",
    );
    let original_real_codex_bin = std::env::var_os("REAL_CODEX_BIN");
    unsafe {
        std::env::set_var("REAL_CODEX_BIN", &fake_codex);
    }
    let result = run_login(&env, LoginOptions::default());
    restore_env("REAL_CODEX_BIN", original_real_codex_bin);

    assert!(result.is_err());
    assert_eq!(
        fs::read_to_string(&env.shared_auth_file).unwrap(),
        "{\"agent_identity\":{\"account_id\":\"previous\"},\"tokens\":{\"refresh_token\":\"old\"}}\n"
    );
    assert!(
        !env.accounts_root.join("account-auth.json").exists(),
        "failed login should not create a derived account"
    );
    assert!(
        !env.accounts_root.join("alice").exists(),
        "failed login should not create the success-test account"
    );
    assert!(!env.accounts_root.join(".lock").exists());
}
