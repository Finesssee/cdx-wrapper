use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::process::Command;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use cdx_wrapper::app_server::AppServerProbeRecord;
use cdx_wrapper::app_server::{
    AppServerAccountSnapshot, AppServerInstanceLedger, AppServerRateLimitSnapshot,
    AppServerRateWindow, AppServerThreadSummary, instance_path, load_instances, now_rfc3339,
    write_instance,
};
use serde_json::Value;

use super::Env;
use super::metadata::{
    metadata_identity_key, metadata_lane_key, metadata_record_key, read_metadata,
};

pub(super) fn initial_instance_ledger(
    env: &Env,
    account: &str,
    instance_id: &str,
    transport: &str,
    listen_url: Option<String>,
    probe: Option<&AppServerProbeRecord>,
) -> Result<AppServerInstanceLedger> {
    let meta = read_metadata(&env.metadata_file(account));
    Ok(AppServerInstanceLedger {
        version: 1,
        source: "app_server".to_string(),
        instance_id: instance_id.to_string(),
        managed: true,
        pid: None,
        transport: transport.to_string(),
        coverage: if transport == "stdio" {
            "telemetry".to_string()
        } else {
            "launch-only".to_string()
        },
        listen_url,
        source_account: account.to_string(),
        identity_key: metadata_identity_key(&meta),
        lane_key: metadata_lane_key(&meta),
        record_key: metadata_record_key(&meta),
        email: meta.email.to_ascii_lowercase(),
        label: if meta.label.is_empty() {
            account.to_string()
        } else {
            meta.label
        },
        started_at: now_rfc3339(),
        updated_at: now_rfc3339(),
        exited_at: None,
        account: probe.and_then(|probe| probe.account.clone()),
        rate_limits: probe.and_then(|probe| probe.rate_limits.clone()),
        rate_limits_by_limit_id: probe
            .map(|probe| probe.rate_limits_by_limit_id.clone())
            .unwrap_or_default(),
        thread_count: probe
            .map(|probe| probe.threads.len() as u64)
            .unwrap_or_default(),
        turn_count: 0,
        total_tokens: 0,
        threads: probe.map(|probe| probe.threads.clone()).unwrap_or_default(),
    })
}

pub(super) fn persist_instance_ledger(
    env: &Env,
    ledger: &Arc<Mutex<AppServerInstanceLedger>>,
) -> Result<()> {
    let snapshot = ledger
        .lock()
        .expect("app-server ledger lock poisoned")
        .clone();
    write_instance(
        &instance_path(&env.base_home, &snapshot.instance_id),
        &snapshot,
    )
}

pub(super) fn app_server_transport(args: &[OsString]) -> String {
    let listen = app_server_listen_url(args).unwrap_or_else(|| "stdio://".to_string());
    if listen.starts_with("ws://") {
        "ws".to_string()
    } else {
        "stdio".to_string()
    }
}

pub(super) fn app_server_listen_url(args: &[OsString]) -> Option<String> {
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        if let Some(value) = text.strip_prefix("--listen=") {
            return Some(value.to_string());
        }
        if text == "--listen" {
            return iter.next().map(|value| value.to_string_lossy().to_string());
        }
    }
    None
}

pub(super) fn current_app_server_processes() -> Result<Vec<(u32, String)>> {
    let processes = Command::new("ps")
        .args(["-eo", "pid=,args="])
        .output()
        .context("failed to run ps for app-server discovery")?;
    let stdout = String::from_utf8_lossy(&processes.stdout);
    let mut rows = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.contains("app-server") || !trimmed.contains("codex") {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(pid_text) = parts.next() else {
            continue;
        };
        let Some(cmdline) = parts.next() else {
            continue;
        };
        let Ok(pid) = pid_text.trim().parse::<u32>() else {
            continue;
        };
        rows.push((pid, cmdline.to_string()));
    }
    Ok(rows)
}

pub(super) fn discover_app_server_instances(env: &Env) -> Result<Vec<AppServerInstanceLedger>> {
    let processes = current_app_server_processes()?;
    discover_app_server_instances_with_processes(env, &processes)
}

pub(super) fn discover_app_server_instances_with_processes(
    env: &Env,
    processes: &[(u32, String)],
) -> Result<Vec<AppServerInstanceLedger>> {
    let mut ledgers = load_instances(&env.base_home)?;
    let mut known_pids = BTreeSet::new();
    for ledger in &ledgers {
        if let Some(pid) = ledger.pid {
            known_pids.insert(pid);
        }
    }

    for (pid, cmdline) in processes {
        if known_pids.contains(pid) {
            continue;
        }
        ledgers.push(AppServerInstanceLedger {
            version: 1,
            source: "app_server".to_string(),
            instance_id: format!("raw-{pid}"),
            managed: false,
            pid: Some(*pid),
            transport: if cmdline.contains("ws://") {
                "ws".to_string()
            } else {
                "stdio".to_string()
            },
            coverage: "discovered-only".to_string(),
            listen_url: parse_listen_from_cmdline(cmdline),
            source_account: String::new(),
            identity_key: String::new(),
            lane_key: "unknown".to_string(),
            record_key: String::new(),
            email: String::new(),
            label: "raw app-server".to_string(),
            started_at: String::new(),
            updated_at: now_rfc3339(),
            exited_at: None,
            account: None,
            rate_limits: None,
            rate_limits_by_limit_id: BTreeMap::new(),
            thread_count: 0,
            turn_count: 0,
            total_tokens: 0,
            threads: Vec::new(),
        });
    }
    Ok(ledgers)
}

pub(super) fn parse_listen_from_cmdline(cmdline: &str) -> Option<String> {
    let parts = cmdline.split_whitespace().collect::<Vec<_>>();
    for (index, part) in parts.iter().enumerate() {
        if let Some(value) = part.strip_prefix("--listen=") {
            return Some(value.to_string());
        }
        if *part == "--listen" {
            return parts.get(index + 1).map(|value| (*value).to_string());
        }
    }
    None
}

pub(super) fn parse_account_snapshot(value: Option<&Value>) -> Option<AppServerAccountSnapshot> {
    let value = value?;
    let object = value.as_object()?;
    Some(AppServerAccountSnapshot {
        auth_mode: object
            .get("type")
            .and_then(Value::as_str)
            .map(|value| value.to_string()),
        email: object
            .get("email")
            .and_then(Value::as_str)
            .map(|value| value.to_ascii_lowercase()),
        plan_type: object
            .get("planType")
            .and_then(Value::as_str)
            .map(|value| value.to_string()),
    })
}

pub(super) fn parse_rate_limits_snapshot(
    value: Option<&Value>,
) -> Option<AppServerRateLimitSnapshot> {
    let value = value?;
    let object = value.as_object()?;
    Some(AppServerRateLimitSnapshot {
        limit_id: object
            .get("limitId")
            .and_then(Value::as_str)
            .map(|value| value.to_string()),
        limit_name: object
            .get("limitName")
            .and_then(Value::as_str)
            .map(|value| value.to_string()),
        plan_type: object
            .get("planType")
            .and_then(Value::as_str)
            .map(|value| value.to_string()),
        primary: parse_rate_window(object.get("primary")),
        secondary: parse_rate_window(object.get("secondary")),
    })
}

pub(super) fn parse_rate_limits_map(
    value: Option<&Value>,
) -> BTreeMap<String, AppServerRateLimitSnapshot> {
    let mut snapshots = BTreeMap::new();
    let Some(object) = value.and_then(Value::as_object) else {
        return snapshots;
    };
    for (key, value) in object {
        if let Some(snapshot) = parse_rate_limits_snapshot(Some(value)) {
            snapshots.insert(key.clone(), snapshot);
        }
    }
    snapshots
}

fn parse_rate_window(value: Option<&Value>) -> Option<AppServerRateWindow> {
    let value = value?;
    let object = value.as_object()?;
    let used_percent = object
        .get("usedPercent")
        .and_then(super::launch::value_as_i64);
    Some(AppServerRateWindow {
        used_percent,
        remaining_percent: used_percent.map(|value| 100 - value),
        window_duration_mins: object
            .get("windowDurationMins")
            .and_then(super::launch::value_as_i64),
        resets_at: object
            .get("resetsAt")
            .and_then(super::launch::value_as_i64)
            .and_then(super::launch::epoch_seconds_to_rfc3339),
    })
}

pub(super) fn parse_thread_list(value: Option<&Value>) -> Vec<AppServerThreadSummary> {
    let mut threads = Vec::new();
    let Some(items) = value.and_then(Value::as_array) else {
        return threads;
    };
    for item in items {
        if let Some(thread) = parse_thread_summary(item) {
            threads.push(thread);
        }
    }
    threads
}

pub(super) fn parse_thread_summary(value: &Value) -> Option<AppServerThreadSummary> {
    let object = value.as_object()?;
    Some(AppServerThreadSummary {
        thread_id: object.get("id")?.as_str()?.to_string(),
        preview: object
            .get("preview")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        cwd: object
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        model_provider: object
            .get("modelProvider")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        source: object
            .get("source")
            .map(super::launch::value_to_compact_string)
            .unwrap_or_else(|| "unknown".to_string()),
        status: object
            .get("status")
            .map(super::launch::value_to_compact_string)
            .unwrap_or_else(|| "unknown".to_string()),
        created_at: object
            .get("createdAt")
            .and_then(super::launch::value_as_i64),
        updated_at: object
            .get("updatedAt")
            .and_then(super::launch::value_as_i64),
        latest_turn_id: None,
        total_tokens: 0,
    })
}

pub(super) fn update_ledger_from_server_message(
    ledger: &Arc<Mutex<AppServerInstanceLedger>>,
    message: &Value,
) {
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return;
    };
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
    match method {
        "account/updated" => {
            let auth_mode = params
                .get("authMode")
                .and_then(Value::as_str)
                .map(|value| value.to_string());
            let plan_type = params
                .get("planType")
                .and_then(Value::as_str)
                .map(|value| value.to_string());
            let mut account = guard.account.clone().unwrap_or_default();
            account.auth_mode = auth_mode;
            if plan_type.is_some() {
                account.plan_type = plan_type.clone();
            }
            guard.account = Some(account);
        }
        "account/rateLimits/updated" => {
            guard.rate_limits = parse_rate_limits_snapshot(params.get("rateLimits"));
        }
        "thread/started" => {
            if let Some(thread) = params.get("thread").and_then(parse_thread_summary)
                && !guard
                    .threads
                    .iter()
                    .any(|item| item.thread_id == thread.thread_id)
            {
                guard.threads.push(thread);
                guard.thread_count = guard.threads.len() as u64;
            }
        }
        "turn/started" | "turn/completed" => {
            guard.turn_count += 1;
            let thread_id = params
                .get("threadId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let turn_id = params
                .get("turn")
                .and_then(|turn| turn.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if let Some(thread) = guard
                .threads
                .iter_mut()
                .find(|thread| thread.thread_id == thread_id)
            {
                thread.latest_turn_id = Some(turn_id);
            }
        }
        "thread/tokenUsage/updated" => {
            let thread_id = params
                .get("threadId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let total_tokens = params
                .get("tokenUsage")
                .and_then(|usage| usage.get("total"))
                .and_then(super::launch::value_as_u64)
                .unwrap_or_default();
            if let Some(index) = guard
                .threads
                .iter()
                .position(|thread| thread.thread_id == thread_id)
            {
                let previous_total = guard.threads[index].total_tokens;
                guard.total_tokens = guard
                    .total_tokens
                    .saturating_sub(previous_total)
                    .saturating_add(total_tokens);
                guard.threads[index].total_tokens = total_tokens;
            }
        }
        _ => {}
    }
    guard.updated_at = now_rfc3339();
}
