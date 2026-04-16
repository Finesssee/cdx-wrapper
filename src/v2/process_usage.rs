use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{Env, ensure_parent};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessUsage {
    pub live_processes: u64,
    pub latest_seen_at: i64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct ProcessLedger {
    #[serde(default)]
    entries: Vec<ProcessEntry>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct ProcessEntry {
    account: String,
    pid: u32,
    started_at: i64,
}

#[allow(dead_code)]
pub fn run_tracked_codex_command(env: &Env, account: &str, mut command: Command) -> Result<i32> {
    let mut child = command.spawn()?;
    register_process(env, account, child.id())?;
    let status = child.wait();
    let cleanup = unregister_process(env, child.id());
    let status = status?;
    cleanup?;
    Ok(status.code().unwrap_or(1))
}

pub fn load_process_usage(env: &Env) -> BTreeMap<String, ProcessUsage> {
    let mut ledger = load_ledger(env);
    prune_dead_entries(&mut ledger);
    save_ledger(env, &ledger).ok();

    let mut usage = BTreeMap::<String, ProcessUsage>::new();
    for entry in ledger.entries {
        let account = entry.account.trim();
        if account.is_empty() {
            continue;
        }
        let item = usage.entry(account.to_string()).or_default();
        item.live_processes += 1;
        item.latest_seen_at = item.latest_seen_at.max(entry.started_at);
    }
    merge_discovered_processes(&mut usage);
    usage
}

pub fn register_process(env: &Env, account: &str, pid: u32) -> Result<()> {
    if account.trim().is_empty() || pid == 0 {
        return Ok(());
    }
    crate::atomic_write::with_exclusive_lock(&env.process_state_file, || {
        let mut ledger = load_ledger(env);
        prune_dead_entries(&mut ledger);
        ledger.entries.retain(|entry| entry.pid != pid);
        ledger.entries.push(ProcessEntry {
            account: account.to_string(),
            pid,
            started_at: chrono::Utc::now().timestamp(),
        });
        save_ledger(env, &ledger)
    })
}

pub fn unregister_process(env: &Env, pid: u32) -> Result<()> {
    if pid == 0 {
        return Ok(());
    }
    crate::atomic_write::with_exclusive_lock(&env.process_state_file, || {
        let mut ledger = load_ledger(env);
        ledger.entries.retain(|entry| entry.pid != pid);
        save_ledger(env, &ledger)
    })
}

fn load_ledger(env: &Env) -> ProcessLedger {
    fs::read_to_string(&env.process_state_file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_ledger(env: &Env, ledger: &ProcessLedger) -> Result<()> {
    ensure_parent(&env.process_state_file)?;
    let payload = format!("{}\n", serde_json::to_string_pretty(ledger)?);
    crate::atomic_write::atomic_write_bytes(&env.process_state_file, payload.as_bytes())
}

fn prune_dead_entries(ledger: &mut ProcessLedger) {
    ledger.entries.retain(|entry| process_is_alive(entry.pid));
}

fn process_is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

fn merge_discovered_processes(usage: &mut BTreeMap<String, ProcessUsage>) {
    #[cfg(target_os = "linux")]
    {
        let proc_root = Path::new("/proc");
        let Ok(entries) = fs::read_dir(proc_root) else {
            return;
        };
        let mut discovered = BTreeMap::<String, ProcessUsage>::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(pid_text) = name.to_str() else {
                continue;
            };
            let Ok(_pid) = pid_text.parse::<u32>() else {
                continue;
            };
            let cmdline_path = entry.path().join("cmdline");
            let Ok(cmdline_raw) = fs::read(&cmdline_path) else {
                continue;
            };
            let argv = cmdline_raw
                .split(|byte| *byte == 0)
                .filter(|segment| !segment.is_empty())
                .map(|segment| String::from_utf8_lossy(segment).into_owned())
                .collect::<Vec<_>>();
            let Some(argv0) = argv.first() else {
                continue;
            };
            let executable = Path::new(argv0)
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or(argv0);
            if executable != "codex" {
                continue;
            }
            let environ_path = entry.path().join("environ");
            let Ok(raw) = fs::read(&environ_path) else {
                continue;
            };
            let mut account = None::<String>;
            let mut started_at = None::<i64>;
            for item in raw.split(|byte| *byte == 0) {
                if item.is_empty() {
                    continue;
                }
                let text = String::from_utf8_lossy(item);
                if let Some(value) = text.strip_prefix("CDX_ACCOUNT_KEY=")
                    && !value.trim().is_empty()
                {
                    account = Some(value.to_string());
                } else if let Some(value) = text.strip_prefix("CDX_LAUNCHED_AT=") {
                    started_at = chrono::DateTime::parse_from_rfc3339(value)
                        .ok()
                        .map(|stamp| stamp.timestamp());
                }
            }
            let Some(account) = account else {
                continue;
            };
            let item = discovered.entry(account).or_default();
            item.live_processes += 1;
            item.latest_seen_at = item.latest_seen_at.max(started_at.unwrap_or_default());
        }
        for (account, discovered_usage) in discovered {
            let item = usage.entry(account).or_default();
            item.live_processes = item.live_processes.max(discovered_usage.live_processes);
            item.latest_seen_at = item.latest_seen_at.max(discovered_usage.latest_seen_at);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn test_env(name: &str) -> Env {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdx-v2-process-usage-{name}-{nonce}"));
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
    fn tracks_live_processes_per_account() {
        let env = test_env("tracks-processes");
        let mut command = Command::new("bash");
        command
            .arg("-lc")
            .arg("sleep 0.2")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let mut child = command.spawn().expect("spawn child");
        register_process(&env, "demo--plus", child.id()).expect("register");
        let usage = load_process_usage(&env);
        assert_eq!(
            usage.get("demo--plus").map(|item| item.live_processes),
            Some(1)
        );

        child.wait().expect("wait child");
        unregister_process(&env, child.id()).expect("unregister");
        let usage = load_process_usage(&env);
        assert!(!usage.contains_key("demo--plus"));
    }
}
