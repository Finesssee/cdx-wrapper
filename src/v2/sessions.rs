use std::fs;

use anyhow::Result;
use serde::Deserialize;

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
}
