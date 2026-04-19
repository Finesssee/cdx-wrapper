use anyhow::{Result, bail};

use cdx_wrapper::v2::{
    Env,
    accounts::discover_native,
    activity::record_account_touch,
    cliproxy::load_snapshot,
    launch::{
        activate_account, ensure_shared_codex, native_codex_exists, run_codex,
        should_track_session_activity,
    },
    selector::{Candidate, build_candidates, select_account_for_resume},
    sessions::{
        latest_marker_fast, pin_recent_session_for_account, pinned_account, resolve_target,
    },
};

fn main() -> Result<()> {
    let env = Env::load();
    ensure_shared_codex(&env)?;
    if !native_codex_exists() {
        bail!("native codex binary not found in PATH");
    }

    let raw_args = std::env::args().skip(1).collect::<Vec<_>>();
    let track_session_activity = should_track_session_activity(&raw_args);
    let mut codex_args = vec!["resume".to_string()];
    let mut resolved_session_id: Option<String> = None;
    if !track_session_activity {
        codex_args.extend(raw_args.clone());
    } else if let Some(first) = raw_args.first() {
        if !first.starts_with('-') {
            let resolved = resolve_target(&env, first)?;
            if resolved.is_empty() {
                if is_full_session_id(first) {
                    bail!("unknown session id: {first}");
                }
                codex_args.push(first.clone());
            } else {
                resolved_session_id = Some(resolved.clone());
                codex_args.push(resolved);
            }
            codex_args.extend_from_slice(&raw_args[1..]);
        } else {
            codex_args.extend(raw_args);
        }
    }

    let accounts = discover_native(&env)?;
    if accounts.is_empty() {
        bail!("no usable codex accounts found");
    }
    let snapshot = load_snapshot(&env)?;
    let candidates = build_candidates(&env, accounts, &snapshot);
    let selected = choose_resume_candidate(&env, &candidates, resolved_session_id.as_deref())?
        .ok_or_else(|| anyhow::anyhow!("no selectable account available"))?;
    activate_account(&env, &selected.account)?;
    record_account_touch(&env, &selected.account.key)?;
    let before_marker = if track_session_activity {
        latest_marker_fast(&env)?
    } else {
        None
    };
    let code = run_codex(
        &env,
        &selected.account.key,
        &codex_args,
        before_marker.clone(),
        resolved_session_id.as_deref(),
    )?;
    if track_session_activity {
        pin_recent_session_for_account(
            &env,
            &selected.account.key,
            before_marker,
            resolved_session_id.as_deref(),
        )?;
    }
    std::process::exit(code);
}

fn is_full_session_id(target: &str) -> bool {
    regex::Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
        .expect("valid full session id regex")
        .is_match(target)
}

fn choose_resume_candidate(
    env: &Env,
    candidates: &[Candidate],
    resolved_session_id: Option<&str>,
) -> Result<Option<Candidate>> {
    if let Some(session_id) = resolved_session_id
        && let Some(account_key) = pinned_account(env, session_id)?
        && let Some(candidate) = candidates
            .iter()
            .find(|candidate| candidate.account.key == account_key)
    {
        return Ok(Some(candidate.clone()));
    }
    select_account_for_resume(env, candidates)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use cdx_wrapper::v2::{
        Env,
        accounts::{Account, AccountMetadata},
        activity::ActivityUsage,
        app_server_usage::AppServerUsage,
        process_usage::ProcessUsage,
        selector::{Candidate, Health},
        sessions::SessionUsage,
    };

    use super::choose_resume_candidate;

    fn test_env(name: &str) -> Env {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdxr-bin-{name}-{nonce}"));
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

    fn candidate(key: &str) -> Candidate {
        Candidate {
            account: Account {
                key: key.to_string(),
                root: PathBuf::from(format!("/tmp/{key}")),
                auth_file: PathBuf::from(format!("/tmp/{key}/auth.json")),
                metadata: AccountMetadata {
                    auth_source: "fresh_login".to_string(),
                    source_account: key.to_string(),
                    ..AccountMetadata::default()
                },
            },
            usage: None,
            process_usage: ProcessUsage::default(),
            session_usage: SessionUsage::default(),
            activity_usage: ActivityUsage::default(),
            app_server_usage: AppServerUsage::default(),
            health: Health::Healthy,
            primary_remaining: 100,
            weekly_remaining: 100,
            total_tokens: 0,
        }
    }

    #[test]
    fn explicit_resume_target_prefers_pinned_account() {
        let env = test_env("prefers-pinned-account");
        fs::create_dir_all(env.accounts_root.join("cache")).expect("create accounts root");
        fs::create_dir_all(env.shared_codex_dir.join("cache")).expect("create shared cache");
        fs::write(env.accounts_root.join(".touched_account"), "a\n").expect("write touched");
        fs::write(
            &env.session_pins_file,
            serde_json::json!({
                "demo-session": {
                    "account": "a",
                    "updated_at": "2026-04-14T00:00:00Z"
                }
            })
            .to_string(),
        )
        .expect("write pin");

        let selected = choose_resume_candidate(
            &env,
            &[candidate("a"), candidate("b")],
            Some("demo-session"),
        )
        .expect("select")
        .expect("candidate");

        assert_eq!(selected.account.key, "a");
    }

    #[test]
    fn explicit_resume_target_falls_back_when_pin_is_missing() {
        let env = test_env("missing-pin-falls-back");
        fs::create_dir_all(env.accounts_root.join("cache")).expect("create accounts root");
        fs::create_dir_all(env.shared_codex_dir.join("cache")).expect("create shared cache");
        fs::write(env.accounts_root.join(".touched_account"), "a\n").expect("write touched");

        let selected = choose_resume_candidate(
            &env,
            &[candidate("a"), candidate("b")],
            Some("demo-session"),
        )
        .expect("select")
        .expect("candidate");

        assert_eq!(selected.account.key, "b");
    }
}
