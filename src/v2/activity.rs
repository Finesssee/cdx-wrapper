use std::collections::BTreeMap;
use std::fs;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{Env, ensure_parent};

const HOT_WINDOW_SECS: i64 = 30 * 60;
const WARM_WINDOW_SECS: i64 = 2 * 60 * 60;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActivityUsage {
    pub hot_events: u64,
    pub warm_events: u64,
    pub latest_seen_at: i64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct ActivityLedger {
    #[serde(default)]
    events: Vec<ActivityEvent>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct ActivityEvent {
    account: String,
    at_unix: i64,
}

pub fn record_account_touch(env: &Env, account: &str) -> Result<()> {
    if account.trim().is_empty() {
        return Ok(());
    }
    crate::atomic_write::with_exclusive_lock(&env.activity_state_file, || {
        let mut ledger = load_ledger(env);
        let now = chrono::Utc::now().timestamp();
        ledger.events.push(ActivityEvent {
            account: account.to_string(),
            at_unix: now,
        });
        prune_events(&mut ledger, now);
        ensure_parent(&env.activity_state_file)?;
        let payload = format!("{}\n", serde_json::to_string_pretty(&ledger)?);
        crate::atomic_write::atomic_write_bytes(&env.activity_state_file, payload.as_bytes())
    })
}

pub fn load_activity_usage(env: &Env) -> BTreeMap<String, ActivityUsage> {
    let mut ledger = load_ledger(env);
    let now = chrono::Utc::now().timestamp();
    prune_events(&mut ledger, now);

    let mut usage = BTreeMap::<String, ActivityUsage>::new();
    for event in ledger.events {
        let entry = usage.entry(event.account).or_default();
        if event.at_unix >= now - HOT_WINDOW_SECS {
            entry.hot_events += 1;
        }
        if event.at_unix >= now - WARM_WINDOW_SECS {
            entry.warm_events += 1;
        }
        entry.latest_seen_at = entry.latest_seen_at.max(event.at_unix);
    }
    usage
}

fn load_ledger(env: &Env) -> ActivityLedger {
    fs::read_to_string(&env.activity_state_file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn prune_events(ledger: &mut ActivityLedger, now: i64) {
    let cutoff = now - WARM_WINDOW_SECS;
    ledger.events.retain(|event| event.at_unix >= cutoff);
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn test_env(name: &str) -> Env {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdx-v2-activity-{name}-{nonce}"));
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

    #[test]
    fn records_and_loads_recent_activity() {
        let env = test_env("records");
        record_account_touch(&env, "demo--plus").expect("record first");
        record_account_touch(&env, "demo--plus").expect("record second");

        let usage = load_activity_usage(&env);
        let demo = usage.get("demo--plus").expect("demo activity");
        assert_eq!(demo.hot_events, 2);
        assert_eq!(demo.warm_events, 2);
        assert!(demo.latest_seen_at > 0);
    }
}
