use std::collections::BTreeMap;
use std::fs;

use anyhow::Result;
use regex::Regex;
use serde::{Deserialize, Serialize};

use super::{Env, ensure_parent};

const HOT_WINDOW_SECS: i64 = 30 * 60;
const WARM_WINDOW_SECS: i64 = 2 * 60 * 60;

#[derive(Clone, Debug, Default, Deserialize)]
struct SessionIndexRow {
    id: String,
    thread_name: String,
    updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct SessionPins {
    #[serde(flatten)]
    entries: BTreeMap<String, SessionPin>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct SessionPin {
    account: String,
    updated_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionUsage {
    pub pinned_sessions: u64,
    pub hot_sessions: u64,
    pub warm_sessions: u64,
    pub latest_seen_at: i64,
}

pub fn resolve_target(env: &Env, target: &str) -> Result<String> {
    if target.trim().is_empty() {
        return Ok(String::new());
    }
    let full_id =
        Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")?;
    let rows = load_rows_with_sync(env, true)?;
    if full_id.is_match(target) {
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

pub fn pinned_account(env: &Env, session_id: &str) -> Result<Option<String>> {
    if session_id.trim().is_empty() {
        return Ok(None);
    }
    let pins = load_pins(env)?;
    Ok(pins.entries.get(session_id).and_then(|pin| {
        let account = pin.account.trim();
        (!account.is_empty()).then(|| account.to_string())
    }))
}

pub fn latest_marker(env: &Env) -> Result<Option<(String, String)>> {
    let rows = load_rows_with_sync(env, true)?;
    Ok(latest_marker_from_rows(rows))
}

pub fn latest_marker_fast(env: &Env) -> Result<Option<(String, String)>> {
    let rows = load_rows_with_sync(env, false)?;
    Ok(latest_marker_from_rows(rows))
}

fn latest_marker_from_rows(rows: Vec<SessionIndexRow>) -> Option<(String, String)> {
    rows.into_iter()
        .max_by(|a, b| {
            a.updated_at
                .cmp(&b.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        })
        .map(|row| (row.id, row.updated_at))
}

pub fn load_session_usage(env: &Env) -> Result<BTreeMap<String, SessionUsage>> {
    let rows = load_rows_with_sync(env, false)?;
    let rows_by_id = rows
        .into_iter()
        .map(|row| (row.id.clone(), row))
        .collect::<BTreeMap<_, _>>();
    let pins = load_pins(env)?;
    let now = chrono::Utc::now().timestamp();
    let mut usage = BTreeMap::<String, SessionUsage>::new();

    for (session_id, pin) in pins.entries {
        let account = pin.account.trim();
        if account.is_empty() {
            continue;
        }
        let entry = usage.entry(account.to_string()).or_default();
        entry.pinned_sessions += 1;

        let seen_at = rows_by_id
            .get(&session_id)
            .and_then(|row| chrono::DateTime::parse_from_rfc3339(&row.updated_at).ok())
            .map(|stamp| stamp.timestamp())
            .or_else(|| {
                chrono::DateTime::parse_from_rfc3339(&pin.updated_at)
                    .ok()
                    .map(|stamp| stamp.timestamp())
            });

        if let Some(seen_at) = seen_at {
            if seen_at >= now - HOT_WINDOW_SECS {
                entry.hot_sessions += 1;
            }
            if seen_at >= now - WARM_WINDOW_SECS {
                entry.warm_sessions += 1;
            }
            entry.latest_seen_at = entry.latest_seen_at.max(seen_at);
        }
    }

    Ok(usage)
}

pub fn pin_recent_session_for_account(
    env: &Env,
    account: &str,
    before_marker: Option<(String, String)>,
    explicit_session_id: Option<&str>,
) -> Result<()> {
    let _ = try_pin_recent_session_for_account(env, account, before_marker, explicit_session_id)?;
    Ok(())
}

pub fn try_pin_recent_session_for_account(
    env: &Env,
    account: &str,
    before_marker: Option<(String, String)>,
    explicit_session_id: Option<&str>,
) -> Result<bool> {
    if let Some(session_id) = explicit_session_id {
        set_session_pin(env, session_id, account)?;
        return Ok(true);
    }
    let after_marker = latest_marker_fast(env)?;
    let touched = match (before_marker, after_marker) {
        (None, Some((after_id, _))) => Some(after_id),
        (Some((before_id, before_updated_at)), Some((after_id, after_updated_at)))
            if before_id != after_id || before_updated_at != after_updated_at =>
        {
            Some(after_id)
        }
        _ => None,
    };
    if let Some(session_id) = touched {
        set_session_pin(env, &session_id, account)?;
        return Ok(true);
    }
    Ok(false)
}

fn load_rows_with_sync(env: &Env, sync_if_needed: bool) -> Result<Vec<SessionIndexRow>> {
    if sync_if_needed {
        let _ = crate::session::sync_global_session_names_if_needed_for_base_home(&env.base_home);
    }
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

fn load_pins(env: &Env) -> Result<SessionPins> {
    if !env.session_pins_file.exists() {
        return Ok(SessionPins::default());
    }
    let text = fs::read_to_string(&env.session_pins_file)?;
    Ok(serde_json::from_str(&text).unwrap_or_default())
}

fn set_session_pin(env: &Env, session_id: &str, account: &str) -> Result<()> {
    if session_id.trim().is_empty() || account.trim().is_empty() {
        return Ok(());
    }
    let mut pins = load_pins(env)?;
    pins.entries.insert(
        session_id.to_string(),
        SessionPin {
            account: account.to_string(),
            updated_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        },
    );
    ensure_parent(&env.session_pins_file)?;
    let payload = format!("{}\n", serde_json::to_string_pretty(&pins)?);
    crate::atomic_write::atomic_write_bytes(&env.session_pins_file, payload.as_bytes())?;
    Ok(())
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
            shared_codex_dir: base.join(".codex"),
            shared_auth_file: base.join(".codex/auth.json"),
            session_index_file: base.join(".codex/session_index.jsonl"),
            session_pins_file: base.join(".codex/cache/cdx-v2-session-pins.json"),
            activity_state_file: base.join(".codex/cache/cdx-v2-activity.json"),
            process_state_file: base.join(".codex/cache/cdx-v2-processes.json"),
            state_sqlite_file: base.join(".codex/state_5.sqlite"),
            cliproxy_state_dir: base.join("cli-proxy-plus"),
            cliproxy_usage_snapshot: base.join("cli-proxy-plus/logs/codex-usage.latest.json"),
            round_robin_state_file: base.join(".codex/cache/cdx-v2-round-robin.json"),
        }
    }

    fn write_index(env: &Env, lines: &[&str]) {
        if let Some(parent) = env.session_index_file.parent() {
            fs::create_dir_all(parent).expect("create session index dir");
        }
        fs::write(&env.session_index_file, lines.join("\n")).expect("write session index");
    }

    fn write_pins(env: &Env, payload: &str) {
        if let Some(parent) = env.session_pins_file.parent() {
            fs::create_dir_all(parent).expect("create pins dir");
        }
        fs::write(&env.session_pins_file, payload).expect("write pins");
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
    fn loads_session_usage_per_account() {
        let env = test_env("session-usage");
        let now = chrono::Utc::now();
        let stale = now - chrono::TimeDelta::hours(3);
        write_index(
            &env,
            &[
                &format!(
                    r#"{{"id":"11111111-1111-1111-1111-111111111111","thread_name":"alpha","updated_at":"{}"}}"#,
                    now.to_rfc3339()
                ),
                &format!(
                    r#"{{"id":"22222222-2222-2222-2222-222222222222","thread_name":"beta","updated_at":"{}"}}"#,
                    (now - chrono::TimeDelta::minutes(45)).to_rfc3339()
                ),
            ],
        );
        write_pins(
            &env,
            &r#"{
  "11111111-1111-1111-1111-111111111111": {
    "account": "alpha--plus",
    "updated_at": "%FIRST%"
  },
  "22222222-2222-2222-2222-222222222222": {
    "account": "alpha--plus",
    "updated_at": "%FIRST%"
  },
  "33333333-3333-3333-3333-333333333333": {
    "account": "beta--team",
    "updated_at": "%STALE%"
  }
}"#
            .replace("%FIRST%", &now.to_rfc3339())
            .replace("%STALE%", &stale.to_rfc3339()),
        );

        let usage = load_session_usage(&env).expect("load session usage");
        let alpha = usage.get("alpha--plus").expect("alpha usage");
        assert_eq!(alpha.pinned_sessions, 2);
        assert_eq!(alpha.hot_sessions, 1);
        assert_eq!(alpha.warm_sessions, 2);

        let beta = usage.get("beta--team").expect("beta usage");
        assert_eq!(beta.pinned_sessions, 1);
        assert_eq!(beta.hot_sessions, 0);
        assert_eq!(beta.warm_sessions, 0);
    }

    #[test]
    fn latest_marker_refreshes_stale_global_session_index() {
        let env = test_env("refreshes-global-index");
        let session_dir = env.shared_codex_dir.join("sessions/2026/04/17");
        fs::create_dir_all(&session_dir).expect("create session dir");
        fs::write(
            session_dir.join("rollout-2026-04-17T01-59-45-019d97a9-dd1c-7220-b811-bfbbf6af6d85.jsonl"),
            concat!(
                r#"{"timestamp":"2026-04-16T19:00:45.106Z","type":"session_meta","payload":{"id":"019d97a9-dd1c-7220-b811-bfbbf6af6d85","cwd":"/tmp/repo"}}
"#,
                r#"{"type":"event_msg","payload":{"type":"user_message","message":"please fix this 😭😭😭 path issue with tiếng Việt emoji and unicode labels right now"}}
"#
            ),
        )
        .expect("write session file");
        write_index(
            &env,
            &[
                r#"{"id":"aaaaaaaa-1111-1111-1111-111111111111","thread_name":"older","updated_at":"2026-04-04T00:00:00Z"}"#,
            ],
        );

        let marker = latest_marker(&env).expect("latest marker");
        let (session_id, updated_at) = marker.expect("marker present");
        assert_eq!(session_id, "019d97a9-dd1c-7220-b811-bfbbf6af6d85");
        assert!(!updated_at.is_empty());

        let refreshed = fs::read_to_string(&env.session_index_file).expect("read session index");
        assert!(refreshed.contains("019d97a9-dd1c-7220-b811-bfbbf6af6d85"));
    }

    #[test]
    fn latest_marker_fast_uses_existing_index_without_global_refresh() {
        let env = test_env("fast-marker-skips-global-refresh");
        let session_dir = env.shared_codex_dir.join("sessions/2026/04/17");
        fs::create_dir_all(&session_dir).expect("create session dir");
        fs::write(
            session_dir.join("rollout-2026-04-17T01-59-45-019d97a9-dd1c-7220-b811-bfbbf6af6d85.jsonl"),
            concat!(
                r#"{"timestamp":"2026-04-16T19:00:45.106Z","type":"session_meta","payload":{"id":"019d97a9-dd1c-7220-b811-bfbbf6af6d85","cwd":"/tmp/repo"}}
"#,
                r#"{"type":"event_msg","payload":{"type":"user_message","message":"please fix this 😭😭😭 path issue with tiếng Việt emoji and unicode labels right now"}}
"#
            ),
        )
        .expect("write session file");
        write_index(
            &env,
            &[
                r#"{"id":"aaaaaaaa-1111-1111-1111-111111111111","thread_name":"older","updated_at":"2026-04-04T00:00:00Z"}"#,
            ],
        );

        let marker = latest_marker_fast(&env).expect("latest fast marker");
        let (session_id, updated_at) = marker.expect("marker present");
        assert_eq!(session_id, "aaaaaaaa-1111-1111-1111-111111111111");
        assert_eq!(updated_at, "2026-04-04T00:00:00Z");

        let unchanged = fs::read_to_string(&env.session_index_file).expect("read session index");
        assert!(!unchanged.contains("019d97a9-dd1c-7220-b811-bfbbf6af6d85"));
    }

    #[test]
    fn can_pin_and_read_session_account() {
        let env = test_env("session-pin");
        pin_recent_session_for_account(
            &env,
            "alpha--plus",
            None,
            Some("11111111-1111-1111-1111-111111111111"),
        )
        .expect("pin");

        let pinned =
            pinned_account(&env, "11111111-1111-1111-1111-111111111111").expect("load pin");
        assert_eq!(pinned.as_deref(), Some("alpha--plus"));
    }

    #[test]
    fn pins_new_latest_session_after_launch() {
        let env = test_env("pin-latest-session");
        let before = latest_marker(&env).expect("before marker");
        write_index(
            &env,
            &[
                r#"{"id":"aaaaaaaa-1111-1111-1111-111111111111","thread_name":"older","updated_at":"2026-04-04T00:00:01Z"}"#,
                r#"{"id":"bbbbbbbb-2222-2222-2222-222222222222","thread_name":"newer","updated_at":"2026-04-04T00:00:02Z"}"#,
            ],
        );

        pin_recent_session_for_account(&env, "beta--team", before, None).expect("pin latest");

        let pinned =
            pinned_account(&env, "bbbbbbbb-2222-2222-2222-222222222222").expect("load pin");
        assert_eq!(pinned.as_deref(), Some("beta--team"));
    }
}
