use std::collections::BTreeMap;
use std::fs;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::Env;

#[derive(Clone, Debug, Default, Deserialize)]
struct SessionIndexRow {
    id: String,
    thread_name: String,
    updated_at: String,
}

pub fn resolve_target(env: &Env, target: &str) -> Result<String> {
    if target.trim().is_empty() {
        return Ok(String::new());
    }
    let rows = load_rows_with_sync(env, true)?;
    if is_full_session_id(target) {
        return Ok(rows
            .iter()
            .find(|row| row.id.eq_ignore_ascii_case(target))
            .map(|row| row.id.clone())
            .unwrap_or_default());
    }
    let needle = target.to_ascii_lowercase();
    let mut rows = rows;
    rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    for matcher in [
        MatchMode::ExactLabel,
        MatchMode::IdPrefix,
        MatchMode::LabelPrefix,
        MatchMode::LabelContains,
    ] {
        let mut unique = Vec::<String>::new();
        for session_id in rows
            .iter()
            .filter(|row| matcher.matches(row, &needle))
            .map(|row| row.id.clone())
        {
            if !unique.contains(&session_id) {
                unique.push(session_id);
            }
        }
        if unique.len() == 1 {
            return Ok(unique[0].clone());
        }
    }
    Ok(String::new())
}

pub fn is_full_session_id(target: &str) -> bool {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];

    let mut parts = target.split('-');
    for expected_len in GROUPS {
        let Some(part) = parts.next() else {
            return false;
        };
        if part.len() != expected_len || !part.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return false;
        }
    }
    parts.next().is_none()
}

#[derive(Debug, PartialEq, Eq)]
pub struct ResumeInvocation {
    pub codex_args: Vec<String>,
    pub session_key: Option<String>,
}

pub fn analyze_resume_invocation(env: &Env, raw_args: Vec<String>) -> Result<ResumeInvocation> {
    let Some(target) = raw_args.first() else {
        return Ok(ResumeInvocation {
            codex_args: raw_args,
            session_key: None,
        });
    };
    if target.starts_with('-') {
        return Ok(ResumeInvocation {
            codex_args: raw_args,
            session_key: None,
        });
    }
    let resolved = resolve_target(env, target)?;
    let session_key = if resolved.is_empty() {
        if is_full_session_id(target) {
            bail!("unknown session id: {target}");
        }
        target.clone()
    } else {
        resolved
    };
    let mut codex_args = raw_args;
    codex_args[0] = session_key.clone();
    Ok(ResumeInvocation {
        codex_args,
        session_key: Some(session_key),
    })
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct SessionAccountMap {
    sessions: BTreeMap<String, String>,
}

fn session_account_map_file(env: &Env) -> std::path::PathBuf {
    env.accounts_root.join(".session-account-map.json")
}

fn load_session_account_map(env: &Env) -> SessionAccountMap {
    fs::read_to_string(session_account_map_file(env))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn previous_account_for_session(env: &Env, target: &str) -> Option<String> {
    load_session_account_map(env).sessions.get(target).cloned()
}

pub fn record_session_account(env: &Env, target: &str, account: &str) -> Result<()> {
    let path = session_account_map_file(env);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut map = load_session_account_map(env);
    map.sessions.insert(target.to_string(), account.to_string());
    crate::atomic_write::atomic_write_bytes(
        &path,
        format!("{}\n", serde_json::to_string_pretty(&map)?).as_bytes(),
    )
}

fn load_rows_with_sync(env: &Env, sync_if_needed: bool) -> Result<Vec<SessionIndexRow>> {
    let _ = sync_if_needed;
    if !env.session_index_file.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&env.session_index_file)?;
    let mut rows = Vec::new();
    for line in text.lines() {
        if let Ok(row) = serde_json::from_str::<SessionIndexRow>(line)
            && !row.id.is_empty()
        {
            rows.push(row);
        }
    }
    Ok(rows)
}

enum MatchMode {
    ExactLabel,
    IdPrefix,
    LabelPrefix,
    LabelContains,
}

impl MatchMode {
    fn matches(&self, row: &SessionIndexRow, needle: &str) -> bool {
        match self {
            Self::ExactLabel => row.thread_name.to_ascii_lowercase() == needle,
            Self::IdPrefix => row.id.to_ascii_lowercase().starts_with(needle),
            Self::LabelPrefix => row.thread_name.to_ascii_lowercase().starts_with(needle),
            Self::LabelContains => row.thread_name.to_ascii_lowercase().contains(needle),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn test_env(name: &str) -> Env {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdx-v2-sessions-{name}-{nonce}"));
        Env {
            base_home: base.clone(),
            accounts_root: base.join(".codex-accounts"),
            shared_codex_dir: base.join(".codex-cli"),
            shared_auth_file: base.join(".codex-cli/auth.json"),
            session_index_file: base.join(".codex-cli/session_index.jsonl"),
        }
    }

    fn write_index(env: &Env, rows: &[&str]) {
        if let Some(parent) = env.session_index_file.parent() {
            fs::create_dir_all(parent).expect("create session index parent");
        }
        fs::write(&env.session_index_file, format!("{}\n", rows.join("\n")))
            .expect("write session index");
    }

    #[test]
    fn rejects_unknown_full_session_id() {
        let env = test_env("rejects-unknown");
        write_index(
            &env,
            &[
                r#"{"id":"11111111-1111-1111-1111-111111111111","thread_name":"alpha","updated_at":"2026-04-04T00:00:00Z"}"#,
            ],
        );
        let resolved =
            resolve_target(&env, "22222222-2222-2222-2222-222222222222").expect("resolve");
        assert!(resolved.is_empty());
    }

    #[test]
    fn accepts_known_full_session_id() {
        let env = test_env("accepts-known");
        write_index(
            &env,
            &[
                r#"{"id":"11111111-1111-1111-1111-111111111111","thread_name":"alpha","updated_at":"2026-04-04T00:00:00Z"}"#,
            ],
        );
        let resolved =
            resolve_target(&env, "11111111-1111-1111-1111-111111111111").expect("resolve");
        assert_eq!(resolved, "11111111-1111-1111-1111-111111111111");
    }

    #[test]
    fn resolves_unique_prefix_and_label_matches() {
        let env = test_env("prefix-and-label");
        write_index(
            &env,
            &[
                r#"{"id":"aaaaaaaa-1111-1111-1111-111111111111","thread_name":"alpha launch","updated_at":"2026-04-04T00:00:02Z"}"#,
                r#"{"id":"bbbbbbbb-2222-2222-2222-222222222222","thread_name":"beta review","updated_at":"2026-04-04T00:00:01Z"}"#,
            ],
        );
        assert_eq!(
            resolve_target(&env, "aaaaaaaa").expect("resolve prefix"),
            "aaaaaaaa-1111-1111-1111-111111111111"
        );
        assert_eq!(
            resolve_target(&env, "beta").expect("resolve label prefix"),
            "bbbbbbbb-2222-2222-2222-222222222222"
        );
        assert_eq!(
            resolve_target(&env, "launch").expect("resolve label contains"),
            "aaaaaaaa-1111-1111-1111-111111111111"
        );
    }

    #[test]
    fn ambiguous_label_returns_empty() {
        let env = test_env("ambiguous-label");
        write_index(
            &env,
            &[
                r#"{"id":"aaaaaaaa-1111-1111-1111-111111111111","thread_name":"fix auth","updated_at":"2026-04-04T00:00:02Z"}"#,
                r#"{"id":"bbbbbbbb-2222-2222-2222-222222222222","thread_name":"fix usage","updated_at":"2026-04-04T00:00:01Z"}"#,
            ],
        );

        assert!(resolve_target(&env, "fix").expect("resolve").is_empty());
    }

    #[test]
    fn resume_invocation_keys_alias_by_resolved_session_id() {
        let env = test_env("resume-alias");
        write_index(
            &env,
            &[
                r#"{"id":"019c7714-3b77-74d1-9866-e1f484aae2ab","thread_name":"latest","updated_at":"2026-05-17T00:00:00Z"}"#,
            ],
        );

        let resume =
            analyze_resume_invocation(&env, args(&["latest", "--model", "gpt-5.5"])).unwrap();

        assert_eq!(
            resume,
            ResumeInvocation {
                codex_args: args(&["019c7714-3b77-74d1-9866-e1f484aae2ab", "--model", "gpt-5.5"]),
                session_key: Some("019c7714-3b77-74d1-9866-e1f484aae2ab".to_string())
            }
        );
    }

    #[test]
    fn resume_invocation_leaves_native_options_unparsed() {
        let env = test_env("resume-native-options");

        let resume =
            analyze_resume_invocation(&env, args(&["--model", "gpt-5.5", "latest"])).unwrap();

        assert_eq!(
            resume,
            ResumeInvocation {
                codex_args: args(&["--model", "gpt-5.5", "latest"]),
                session_key: None
            }
        );
    }

    #[test]
    fn session_account_map_round_trips() {
        let env = test_env("session-account-map");
        record_session_account(&env, "session-a", "alice").unwrap();

        assert_eq!(
            previous_account_for_session(&env, "session-a").as_deref(),
            Some("alice")
        );
        assert_eq!(previous_account_for_session(&env, "session-b"), None);
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }
}
