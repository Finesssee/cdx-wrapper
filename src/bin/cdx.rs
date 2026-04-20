use anyhow::{Result, bail};
use chrono::{DateTime, Duration, Utc};

use cdx_wrapper::v2::{
    Env,
    accounts::discover_native,
    activity::record_account_touch,
    cliproxy::load_snapshot,
    launch::{
        activate_account, ensure_shared_codex, native_codex_exists, run_codex,
        should_track_session_activity,
    },
    selector::{Candidate, build_candidates, select_account},
    sessions::{latest_marker_fast, pin_recent_session_for_account},
};

const RECENT_LOGIN_STICKY_WINDOW_MINUTES: i64 = 15;

fn main() -> Result<()> {
    let env = Env::load();
    ensure_shared_codex(&env)?;
    if !native_codex_exists() {
        bail!("native codex binary not found in PATH");
    }

    let accounts = discover_native(&env)?;
    if accounts.is_empty() {
        bail!("no usable codex accounts found");
    }
    let snapshot = load_snapshot(&env)?;
    let candidates = build_candidates(&env, accounts, &snapshot);
    let selected = preferred_recent_login_candidate(&candidates)
        .or(select_account(&env, &candidates)?)
        .ok_or_else(|| anyhow::anyhow!("no selectable account available"))?;
    activate_account(&env, &selected.account)?;
    record_account_touch(&env, &selected.account.key)?;
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let track_session_activity = should_track_session_activity(&args);
    let before_marker = if track_session_activity {
        latest_marker_fast(&env)?
    } else {
        None
    };
    let code = run_codex(
        &env,
        &selected.account.key,
        &args,
        before_marker.clone(),
        None,
    )?;
    if track_session_activity {
        pin_recent_session_for_account(&env, &selected.account.key, before_marker, None)?;
    }
    std::process::exit(code);
}

fn preferred_recent_login_candidate(candidates: &[Candidate]) -> Option<Candidate> {
    candidates
        .iter()
        .filter_map(|candidate| {
            if !matches!(
                candidate.account.metadata.auth_source.as_str(),
                "fresh_login" | "native_login"
            ) {
                return None;
            }
            let last_login_at = parse_rfc3339(&candidate.account.metadata.last_login_at)?;
            let elapsed = Utc::now().signed_duration_since(last_login_at);
            if elapsed < Duration::zero()
                || elapsed > Duration::minutes(RECENT_LOGIN_STICKY_WINDOW_MINUTES)
            {
                return None;
            }
            Some((last_login_at, candidate))
        })
        .max_by(|left, right| left.0.cmp(&right.0))
        .map(|(_, candidate)| candidate.clone())
}

fn parse_rfc3339(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value.trim())
        .ok()
        .map(|timestamp| timestamp.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cdx_wrapper::v2::{
        accounts::{Account, AccountMetadata},
        activity::ActivityUsage,
        app_server_usage::AppServerUsage,
        process_usage::ProcessUsage,
        selector::Health,
        sessions::SessionUsage,
    };
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_env(name: &str) -> Env {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdx-bin-{name}-{nonce}"));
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

    fn candidate(key: &str, auth_source: &str, last_login_at: &str) -> Candidate {
        Candidate {
            account: Account {
                key: key.to_string(),
                root: PathBuf::from(format!("/tmp/{key}")),
                auth_file: PathBuf::from(format!("/tmp/{key}/auth.json")),
                metadata: AccountMetadata {
                    auth_source: auth_source.to_string(),
                    last_login_at: last_login_at.to_string(),
                    ..AccountMetadata::default()
                },
            },
            usage: None,
            process_usage: ProcessUsage::default(),
            session_usage: SessionUsage::default(),
            activity_usage: ActivityUsage::default(),
            app_server_usage: AppServerUsage::default(),
            health: Health::Unknown,
            primary_remaining: 0,
            weekly_remaining: 0,
            total_tokens: 0,
        }
    }

    #[test]
    fn most_recent_fresh_login_is_preferred() {
        let _env = test_env("prefer-recent-login");
        let recent = (Utc::now() - Duration::minutes(2)).to_rfc3339();
        let older = (Utc::now() - Duration::minutes(10)).to_rfc3339();
        let candidates = vec![
            candidate("older--team", "fresh_login", &older),
            candidate("demo--team", "fresh_login", &recent),
        ];

        let selected = preferred_recent_login_candidate(&candidates).expect("preferred candidate");

        assert_eq!(selected.account.key, "demo--team");
    }

    #[test]
    fn stale_login_does_not_override_selector() {
        let _env = test_env("stale-login-not-preferred");
        let stale =
            (Utc::now() - Duration::minutes(RECENT_LOGIN_STICKY_WINDOW_MINUTES + 5)).to_rfc3339();
        let candidates = vec![candidate("demo--team", "fresh_login", &stale)];

        assert!(preferred_recent_login_candidate(&candidates).is_none());
    }

    #[test]
    fn test_rc3_fresh_login_wins_over_higher_scoring_account_within_window() {
        let env = test_env("rc3-fresh-wins-within-window");
        // A fresh-login account within the 15-minute sticky window should be
        // preferred over any non-fresh-login candidate regardless of other scoring.
        let within_window = (Utc::now() - Duration::minutes(5)).to_rfc3339();

        // Competing candidate: genuinely better in every scoring dimension
        // (Healthy, high primary/weekly quota, large total_tokens) but NOT a
        // fresh_login — should win when scoring alone decides.
        let mut high_score = candidate("high-score--team", "sso", &within_window);
        high_score.health = Health::Healthy;
        high_score.primary_remaining = 80;
        high_score.weekly_remaining = 80;
        high_score.total_tokens = 5_000;

        // Fresh-login candidate: worse on every scoring axis but IS a fresh_login
        // within the sticky window — must beat real scoring via the override.
        let mut fresh = candidate("fresh--team", "fresh_login", &within_window);
        fresh.health = Health::Healthy;
        fresh.primary_remaining = 30;
        fresh.weekly_remaining = 30;
        fresh.total_tokens = 100;

        let candidates = vec![high_score, fresh];

        // --- Part 1: prove scoring alone favours the high-score account ---
        // Without the sticky-window logic select_account() must pick high-score.
        let plain = select_account(&env, &candidates)
            .expect("select_account must not fail")
            .expect("at least one candidate should be selectable");
        assert_eq!(
            plain.account.key, "high-score--team",
            "without the sticky-window override, the higher-scoring account must win"
        );

        // --- Part 2: full selection path — sticky window beats real scoring ---
        // Replicate exactly what main() does:
        //   preferred_recent_login_candidate(...).or(select_account(...)?)
        let sticky = preferred_recent_login_candidate(&candidates)
            .or_else(|| select_account(&env, &candidates).expect("select_account must not fail"))
            .expect("a candidate must be selected via the full path");
        assert_eq!(
            sticky.account.key, "fresh--team",
            "fresh_login within the sticky window must override real scoring on the full path"
        );
    }

    #[test]
    fn test_rc3_fresh_login_preference_expires_after_window() {
        let _env = test_env("rc3-fresh-expires-after-window");
        // Once the sticky window has elapsed, preferred_recent_login_candidate
        // returns None, allowing the normal selector logic to take over.
        let expired =
            (Utc::now() - Duration::minutes(RECENT_LOGIN_STICKY_WINDOW_MINUTES + 1)).to_rfc3339();
        let candidates = vec![candidate("fresh--team", "fresh_login", &expired)];
        assert!(
            preferred_recent_login_candidate(&candidates).is_none(),
            "fresh_login preference must expire after the sticky window"
        );
    }
}
