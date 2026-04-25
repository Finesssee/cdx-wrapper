use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::Utc;
use serde_json::{Value, json};

use super::{Env, accounts::validate_account_key, ensure_parent};
use crate::ensure_owner_only_file;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationReport {
    pub imported: Vec<String>,
    pub refreshed: Vec<String>,
    pub recovered: Vec<PathBuf>,
    pub skipped: Vec<String>,
    pub legacy_marker: Option<PathBuf>,
}

pub fn migrate(env: &Env) -> Result<MigrationReport> {
    fs::create_dir_all(&env.shared_codex_dir)?;
    fs::create_dir_all(&env.accounts_root)?;
    fs::create_dir_all(env.accounts_root.join(".recovered"))?;
    let mut report = MigrationReport::default();

    refresh_metadata_for_existing_accounts(env)?;
    import_legacy_auths(env, &mut report)?;
    reconcile_shared_auth(env, &mut report)?;
    report.legacy_marker = write_legacy_marker(env)?;
    Ok(report)
}

fn refresh_metadata_for_existing_accounts(env: &Env) -> Result<()> {
    if !env.accounts_root.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(&env.accounts_root)? {
        let entry = entry?;
        let root = entry.path();
        if !root.is_dir() {
            continue;
        }
        let label = entry.file_name().to_string_lossy().to_string();
        if validate_account_key(&label).is_err() {
            continue;
        }
        let auth_file = account_auth_file(env, &label);
        if !auth_file.exists() {
            continue;
        }
        let bytes = fs::read(&auth_file)?;
        let identity = auth_identity_from_bytes(&bytes);
        write_metadata(
            &env.accounts_root.join(&label).join(".codex-account.json"),
            &label,
            identity.as_ref(),
        )?;
        ensure_owner_only_file(&auth_file)?;
    }
    Ok(())
}

fn import_legacy_auths(env: &Env, report: &mut MigrationReport) -> Result<()> {
    let legacy_root = env.base_home.join(".codex-cdx");
    if !legacy_root.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(&legacy_root)? {
        let entry = entry?;
        let root = entry.path();
        if !root.is_dir() {
            continue;
        }
        let raw_label = entry.file_name().to_string_lossy().to_string();
        let Some(auth_file) = legacy_auth_file(&root) else {
            continue;
        };
        let label = normalize_label(&raw_label);
        if label.is_empty() || validate_account_key(&label).is_err() {
            report.skipped.push(raw_label);
            continue;
        }
        let bytes = fs::read(&auth_file)?;
        let identity = auth_identity_from_bytes(&bytes);
        let destination = account_auth_file(env, &label);
        if !destination.exists() {
            write_account_auth(env, &label, &bytes, identity.as_ref())?;
            report.imported.push(label);
            continue;
        }
        let existing = fs::read(&destination)?;
        let existing_identity = auth_identity_from_bytes(&existing);
        if identity_match(identity.as_ref(), existing_identity.as_ref()) {
            if should_replace_auth(&auth_file, &destination) {
                backup_existing_auth(&destination)?;
                write_account_auth(env, &label, &bytes, identity.as_ref())?;
                report.refreshed.push(label);
            } else {
                report.skipped.push(label);
            }
        } else {
            let imported_label = conflict_label(env, &label);
            write_account_auth(env, &imported_label, &bytes, identity.as_ref())?;
            report.imported.push(imported_label);
        }
    }
    Ok(())
}

fn reconcile_shared_auth(env: &Env, report: &mut MigrationReport) -> Result<()> {
    if !env.shared_auth_file.exists() {
        return Ok(());
    }
    let shared = fs::read(&env.shared_auth_file)?;
    let shared_identity = auth_identity_from_bytes(&shared);
    for account in super::accounts::discover_all(env)? {
        let account_bytes = fs::read(&account.auth_file)?;
        let account_identity = auth_identity_from_bytes(&account_bytes);
        if identity_match(shared_identity.as_ref(), account_identity.as_ref()) {
            if shared != account_bytes {
                crate::atomic_write::atomic_write_bytes(&account.auth_file, &shared)?;
                ensure_owner_only_file(&account.auth_file)?;
                report.refreshed.push(account.key.clone());
            }
            if !env.accounts_root.join(".active_account").exists() {
                write_marker(&env.accounts_root.join(".active_account"), &account.key)?;
            }
            return Ok(());
        }
    }
    let label = format!("imported-{}", Utc::now().format("%Y%m%d-%H%M%S"));
    if !account_auth_file(env, &label).exists() {
        write_account_auth(env, &label, &shared, shared_identity.as_ref())?;
        report.imported.push(label);
    } else {
        let recovered = recover_auth(env, &shared)?;
        report.recovered.push(recovered);
    }
    Ok(())
}

fn legacy_auth_file(root: &Path) -> Option<PathBuf> {
    [root.join(".codex/auth.json"), root.join("auth.json")]
        .into_iter()
        .find(|path| path.exists())
}

fn write_account_auth(
    env: &Env,
    label: &str,
    bytes: &[u8],
    identity: Option<&AuthIdentity>,
) -> Result<()> {
    let auth_file = account_auth_file(env, label);
    ensure_parent(&auth_file)?;
    crate::atomic_write::atomic_write_bytes(&auth_file, bytes)?;
    ensure_owner_only_file(&auth_file)?;
    write_metadata(
        &env.accounts_root.join(label).join(".codex-account.json"),
        label,
        identity,
    )
}

fn write_metadata(path: &Path, label: &str, identity: Option<&AuthIdentity>) -> Result<()> {
    let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let payload = json!({
        "schema_version": 1,
        "label": label,
        "updated_at": now,
        "email": identity.and_then(|id| id.email.clone()).unwrap_or_default(),
        "account_id": identity.and_then(|id| id.account_id.clone()).unwrap_or_default(),
        "chatgpt_user_id": identity.and_then(|id| id.chatgpt_user_id.clone()).unwrap_or_default(),
        "auth_fingerprint": identity.map(|id| id.fingerprint.clone()).unwrap_or_default(),
    });
    ensure_parent(path)?;
    crate::atomic_write::atomic_write_bytes(
        path,
        format!("{}\n", serde_json::to_string_pretty(&payload)?).as_bytes(),
    )?;
    Ok(())
}

fn write_marker(path: &Path, value: &str) -> Result<()> {
    ensure_parent(path)?;
    crate::atomic_write::atomic_write_bytes(path, format!("{value}\n").as_bytes())
}

fn write_legacy_marker(env: &Env) -> Result<Option<PathBuf>> {
    let legacy_root = env.base_home.join(".codex-cdx");
    if !legacy_root.exists() {
        return Ok(None);
    }
    let marker = legacy_root.join(".deprecated-by-cdx-wrapper");
    crate::atomic_write::atomic_write_bytes(
        &marker,
        b"cdx-wrapper now stores only per-account auth.json under ~/.codex-accounts and shares runtime state under ~/.codex. This legacy directory was not deleted.\n",
    )?;
    Ok(Some(marker))
}

fn recover_auth(env: &Env, bytes: &[u8]) -> Result<PathBuf> {
    let path = env
        .accounts_root
        .join(".recovered")
        .join(format!("auth-{}.json", Utc::now().format("%Y%m%d-%H%M%S")));
    crate::atomic_write::atomic_write_bytes(&path, bytes)?;
    ensure_owner_only_file(&path)?;
    Ok(path)
}

fn backup_existing_auth(path: &Path) -> Result<()> {
    let backup = path.with_file_name(format!(
        "auth.json.bak-{}",
        Utc::now().format("%Y%m%d-%H%M%S")
    ));
    fs::copy(path, backup)?;
    Ok(())
}

fn should_replace_auth(source: &Path, destination: &Path) -> bool {
    let source_modified = source.metadata().and_then(|m| m.modified()).ok();
    let dest_modified = destination.metadata().and_then(|m| m.modified()).ok();
    matches!((source_modified, dest_modified), (Some(source), Some(dest)) if source > dest)
}

fn conflict_label(env: &Env, label: &str) -> String {
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let base = format!("{label}-imported-{stamp}");
    if !account_auth_file(env, &base).exists() {
        return base;
    }
    for index in 2.. {
        let candidate = format!("{base}-{index}");
        if !account_auth_file(env, &candidate).exists() {
            return candidate;
        }
    }
    unreachable!()
}

fn account_auth_file(env: &Env, label: &str) -> PathBuf {
    env.accounts_root
        .join(label)
        .join(".codex")
        .join("auth.json")
}

fn normalize_label(value: &str) -> String {
    let mut out = String::new();
    let mut last_separator = false;
    for ch in value.trim().to_ascii_lowercase().chars() {
        let mapped = if ch.is_ascii_alphanumeric() { ch } else { '-' };
        if mapped == '-' {
            if !last_separator {
                out.push('-');
            }
            last_separator = true;
        } else {
            out.push(mapped);
            last_separator = false;
        }
    }
    out.trim_matches('-').chars().take(64).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AuthIdentity {
    email: Option<String>,
    account_id: Option<String>,
    chatgpt_user_id: Option<String>,
    fingerprint: String,
}

fn auth_identity_from_bytes(bytes: &[u8]) -> Option<AuthIdentity> {
    let value = serde_json::from_slice::<Value>(bytes).ok()?;
    let agent_identity = value.get("agent_identity").and_then(Value::as_object);
    Some(AuthIdentity {
        email: agent_identity
            .and_then(|identity| identity.get("email"))
            .and_then(Value::as_str)
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty()),
        account_id: agent_identity
            .and_then(|identity| identity.get("account_id"))
            .and_then(Value::as_str)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        chatgpt_user_id: agent_identity
            .and_then(|identity| identity.get("chatgpt_user_id"))
            .and_then(Value::as_str)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty()),
        fingerprint: auth_fingerprint(bytes),
    })
}

fn auth_fingerprint(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("fnv64:{hash:016x}")
}

fn identity_match(left: Option<&AuthIdentity>, right: Option<&AuthIdentity>) -> bool {
    let Some(left) = left else {
        return false;
    };
    let Some(right) = right else {
        return false;
    };
    for (left_value, right_value) in [
        (&left.account_id, &right.account_id),
        (&left.chatgpt_user_id, &right.chatgpt_user_id),
        (&left.email, &right.email),
    ] {
        if left_value.is_some() || right_value.is_some() {
            return left_value == right_value;
        }
    }
    left.fingerprint == right.fingerprint
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_env(name: &str) -> Env {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdx-v2-migrate-{name}-{nonce}"));
        Env {
            base_home: base.clone(),
            accounts_root: base.join(".codex-accounts"),
            shared_codex_dir: base.join(".codex"),
            shared_auth_file: base.join(".codex/auth.json"),
            session_index_file: base.join(".codex/session_index.jsonl"),
            session_pins_file: base.join(".codex/cache/pins.json"),
            activity_state_file: base.join(".codex/cache/activity.json"),
            process_state_file: base.join(".codex/cache/process.json"),
            state_sqlite_file: base.join(".codex/state_5.sqlite"),
            cliproxy_state_dir: base.join("cli-proxy-plus"),
            cliproxy_usage_snapshot: base.join("cli-proxy-plus/logs/codex-usage.latest.json"),
            round_robin_state_file: base.join(".codex/cache/round-robin.json"),
        }
    }

    fn auth(account_id: &str) -> String {
        format!(
            "{{\"agent_identity\":{{\"account_id\":\"{account_id}\"}},\"tokens\":{{\"refresh_token\":\"token-{account_id}\"}}}}\n"
        )
    }

    #[test]
    fn migrate_imports_only_legacy_auth_and_marks_legacy_dir() {
        let env = test_env("legacy-import");
        let legacy_auth = env.base_home.join(".codex-cdx/alice/.codex/auth.json");
        fs::create_dir_all(legacy_auth.parent().unwrap()).unwrap();
        fs::write(&legacy_auth, auth("acct-alice")).unwrap();
        fs::create_dir_all(env.base_home.join(".codex-cdx/alice/sessions")).unwrap();

        let report = migrate(&env).unwrap();

        assert_eq!(report.imported, vec!["alice"]);
        assert!(env.accounts_root.join("alice/.codex/auth.json").exists());
        assert!(!env.accounts_root.join("alice/.codex/sessions").exists());
        assert!(
            env.base_home
                .join(".codex-cdx/.deprecated-by-cdx-wrapper")
                .exists()
        );
    }

    #[test]
    fn migrate_reconciles_shared_auth_into_matching_account() {
        let env = test_env("shared-reconcile");
        let account_auth = env.accounts_root.join("alice/.codex/auth.json");
        fs::create_dir_all(account_auth.parent().unwrap()).unwrap();
        fs::write(&account_auth, auth("acct-alice")).unwrap();
        fs::create_dir_all(&env.shared_codex_dir).unwrap();
        fs::write(&env.shared_auth_file, auth("acct-alice-refreshed")).unwrap();
        fs::write(
            &env.shared_auth_file,
            "{\"agent_identity\":{\"account_id\":\"acct-alice\"},\"tokens\":{\"refresh_token\":\"fresh\"}}\n",
        )
        .unwrap();

        let report = migrate(&env).unwrap();

        assert!(report.refreshed.contains(&"alice".to_string()));
        assert!(
            fs::read_to_string(&account_auth)
                .unwrap()
                .contains("\"fresh\"")
        );
        assert_eq!(
            fs::read_to_string(env.accounts_root.join(".active_account")).unwrap(),
            "alice\n"
        );
    }
}
