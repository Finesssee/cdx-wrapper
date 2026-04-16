use std::path::Path;
use std::process::Command;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use super::Env;
use super::accounts::{list_accounts, visible_account_names};
use super::dto::McpReportPayload;
use super::metadata::read_metadata;
use super::symlinks::read_link_target;

pub(super) fn run_doctor_text(env: &Env) -> Result<()> {
    let payload = doctor_json(env)?;
    let visible_accounts = visible_account_names(env)?;
    let checks = payload
        .get("checks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let accounts = payload
        .get("accounts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut failures = 0usize;
    let mut warnings = 0usize;

    for check in &checks {
        let ok = check.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let label = check.get("label").and_then(Value::as_str).unwrap_or("-");
        let path = check.get("path").and_then(Value::as_str).unwrap_or("-");
        if ok {
            println!("OK    {label}: {path}");
        } else {
            failures += 1;
            println!("FAIL  {label}: missing {path}");
        }
    }

    if let Some(active) = payload.get("active_account").and_then(Value::as_str) {
        if active.is_empty() {
            println!("WARN  active-account: none recorded yet");
        } else if visible_accounts.iter().any(|account| account == active) {
            println!("OK    active-account: {active}");
        } else {
            println!("WARN  active-account: {active} (not a saved account anymore)");
        }
    }
    if let Some(touched) = payload.get("touched_account").and_then(Value::as_str)
        && !touched.is_empty()
    {
        if visible_accounts.iter().any(|account| account == touched) {
            println!("OK    touched-account: {touched}");
        } else {
            println!("WARN  touched-account: {touched} (not a saved account anymore)");
        }
    }

    for account in &accounts {
        let account_name = account
            .get("account")
            .and_then(Value::as_str)
            .unwrap_or("-");
        println!("INFO  account: {account_name}");
        let auth_ok = account
            .get("auth_ok")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let auth_path = account
            .get("auth_path")
            .and_then(Value::as_str)
            .unwrap_or("-");
        if auth_ok {
            println!("OK    auth: {auth_path}");
        } else {
            failures += 1;
            println!("FAIL  auth: missing {auth_path}");
        }
        if let Some(checks) = account.get("checks").and_then(Value::as_array) {
            for check in checks {
                let ok = check.get("ok").and_then(Value::as_bool).unwrap_or(false);
                let label = check.get("label").and_then(Value::as_str).unwrap_or("-");
                let path = check.get("path").and_then(Value::as_str).unwrap_or("-");
                let target = check.get("target").and_then(Value::as_str).unwrap_or("-");
                if ok {
                    println!("OK    {label}: {path} -> {target}");
                } else {
                    failures += 1;
                    println!("FAIL  {label}: {path} -> invalid (expected {target})");
                }
            }
        }
    }

    let runtime = payload.get("runtime").cloned().unwrap_or(Value::Null);
    let runtime_supported = runtime
        .get("supported")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if runtime_supported {
        let stale_groups = runtime
            .get("stale_groups_found")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let stale_processes = runtime
            .get("stale_processes_found")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let broken_dirs = runtime
            .get("broken_helper_dirs_found")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let remaining_groups = runtime
            .get("remaining_stale_groups")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if stale_groups > 0 || broken_dirs > 0 {
            warnings += 1;
            println!(
                "WARN  runtime: stale groups {stale_groups} · stale processes {stale_processes} · broken helper dirs {broken_dirs} · remaining {remaining_groups}"
            );
        } else {
            println!(
                "OK    runtime: stale groups {stale_groups} · stale processes {stale_processes} · broken helper dirs {broken_dirs}"
            );
        }
        if let Some(accounts) = runtime.get("affected_accounts").and_then(Value::as_array) {
            let labels = accounts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            if !labels.is_empty() {
                println!("INFO  runtime-accounts: {}", labels.join(", "));
            }
        }
        if let Some(root_pids) = runtime.get("stale_root_pids").and_then(Value::as_array) {
            let labels = root_pids
                .iter()
                .filter_map(Value::as_i64)
                .map(|pid| pid.to_string())
                .collect::<Vec<_>>();
            if !labels.is_empty() {
                println!("INFO  runtime-root-pids: {}", labels.join(", "));
            }
        }
    } else {
        println!("INFO  runtime: unsupported on this platform");
    }

    let mcp = payload.get("mcp").cloned().unwrap_or(Value::Null);
    let janitor = payload.get("mcp_janitor").cloned().unwrap_or(Value::Null);
    let stale = mcp
        .get("summary")
        .and_then(|summary| summary.get("by_state"))
        .and_then(|states| states.get("stale"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let candidate = mcp
        .get("summary")
        .and_then(|summary| summary.get("by_state"))
        .and_then(|states| states.get("candidate_stale"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let unmanaged = mcp
        .get("summary")
        .and_then(|summary| summary.get("unmanaged_server_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if stale > 0 || candidate > 0 || unmanaged > 0 {
        warnings += 1;
        println!("WARN  mcp: stale {stale} · candidate {candidate} · unmanaged {unmanaged}");
    } else {
        println!("OK    mcp: stale {stale} · candidate {candidate} · unmanaged {unmanaged}");
    }

    let supported = janitor
        .get("supported")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let installed = janitor
        .get("installed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let loaded = janitor
        .get("loaded")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let plist_path = janitor
        .get("plist_path")
        .and_then(Value::as_str)
        .unwrap_or("");
    if supported {
        let janitor_state = if loaded {
            "loaded"
        } else if installed {
            "installed"
        } else {
            "missing"
        };
        if loaded {
            println!("OK    mcp-janitor: {janitor_state} {plist_path}");
        } else {
            warnings += 1;
            println!("WARN  mcp-janitor: {janitor_state} {plist_path}");
        }
    } else {
        println!("INFO  mcp-janitor: unsupported on this platform");
    }
    if let Some(log_path) = janitor.get("log_path").and_then(Value::as_str)
        && !log_path.is_empty()
    {
        println!("INFO  mcp-janitor-log: {log_path}");
    }
    if let Some(last_periodic) = mcp.get("last_periodic_run").and_then(Value::as_str)
        && !last_periodic.is_empty()
    {
        println!("INFO  mcp-last-periodic-run: {last_periodic}");
    }
    if let Some(unmanaged_servers) = mcp.get("unmanaged_servers").and_then(Value::as_array) {
        for server in unmanaged_servers {
            let name = server.get("name").and_then(Value::as_str).unwrap_or("-");
            let command = server.get("command").and_then(Value::as_str).unwrap_or("-");
            println!("WARN  unmanaged-local-mcp: {name} ({command})");
        }
    }

    if failures == 0 && warnings == 0 {
        println!("OK    doctor: all checks passed");
    } else if failures == 0 {
        println!("WARN  doctor: 0 failures, {warnings} warning(s)");
    } else {
        println!("FAIL  doctor: {failures} check(s) failed");
        bail!("doctor failed");
    }
    Ok(())
}

pub(super) fn doctor_json(env: &Env) -> Result<Value> {
    let runtime = super::runtime_health_report(env, super::CleanupMode::Observe);
    let checks = vec![
        json!({"label":"accounts-root","ok":env.root.exists(),"path":env.root}),
        json!({"label":"global-codex-dir","ok":env.global_codex_dir.exists(),"path":env.global_codex_dir}),
        json!({"label":"global-config","ok":env.global_config_file.exists(),"path":env.global_config_file}),
        json!({"label":"global-agents","ok":env.global_agents_file.exists(),"path":env.global_agents_file}),
        json!({"label":"global-history","ok":env.global_history_file.exists(),"path":env.global_history_file}),
        json!({"label":"global-session-index","ok":env.global_session_index_file.exists(),"path":env.global_session_index_file}),
        json!({"label":"global-state-sqlite","ok":env.global_state_sqlite_file.exists(),"path":env.global_state_sqlite_file}),
    ];

    let mut accounts = Vec::new();
    for account in list_accounts(env)? {
        let codex_dir = env.codex_dir(&account);
        let auth_path = env.auth_file(&account);
        let checks = vec![
            link_check(
                "config",
                &codex_dir.join("config.toml"),
                &env.global_config_file,
            ),
            link_check(
                "agents",
                &codex_dir.join("AGENTS.md"),
                &env.global_agents_file,
            ),
            link_check(
                "history",
                &codex_dir.join("history.jsonl"),
                &env.global_history_file,
            ),
            link_check(
                "session-index",
                &codex_dir.join("session_index.jsonl"),
                &env.global_session_index_file,
            ),
            link_check(
                "sessions",
                &codex_dir.join("sessions"),
                &env.global_sessions_dir,
            ),
            link_check("log", &codex_dir.join("log"), &env.global_log_dir),
            link_check(
                "shell-snapshots",
                &codex_dir.join("shell_snapshots"),
                &env.global_shell_snapshots_dir,
            ),
            link_check(
                "sqlite-dir",
                &codex_dir.join("sqlite"),
                &env.global_sqlite_dir,
            ),
            link_check(
                "state-sqlite",
                &codex_dir.join("state_5.sqlite"),
                &env.global_state_sqlite_file,
            ),
            link_check("cache", &codex_dir.join("cache"), &env.global_cache_dir),
            link_check("tmp", &codex_dir.join("tmp"), &env.global_tmp_dir),
        ];
        accounts.push(json!({
            "account": account,
            "auth_ok": auth_path.exists(),
            "auth_path": auth_path,
            "checks": checks,
        }));
    }

    Ok(json!({
        "ok": checks.iter().all(|item| item.get("ok").and_then(Value::as_bool).unwrap_or(false))
            && accounts.iter().all(|account|
                account.get("auth_ok").and_then(Value::as_bool).unwrap_or(false)
                && account.get("checks").and_then(Value::as_array).map(|checks|
                    checks.iter().all(|check| check.get("ok").and_then(Value::as_bool).unwrap_or(false))
                ).unwrap_or(true)
            ),
        "active_account": super::active_account(env).unwrap_or_default(),
        "touched_account": super::touched_account(env).unwrap_or_default(),
        "checks": checks,
        "accounts": accounts,
        "runtime": runtime,
        "mcp": super::mcp_report(env)?,
        "mcp_janitor": super::janitor_status(env)?,
    }))
}

fn link_check(label: &str, path: &Path, target: &Path) -> Value {
    let ok = read_link_target(path)
        .map(|actual| actual == target)
        .unwrap_or(false);
    json!({
        "label": label,
        "ok": ok,
        "path": path,
        "target": target,
    })
}

pub(super) fn run_audit(env: &Env) -> Result<()> {
    let runtime = super::runtime_health_report(env, super::CleanupMode::Observe);
    let auth_rows = super::auth_summary_rows(env)?;
    let auth_map = auth_rows
        .into_iter()
        .map(|row| (row.account.clone(), row))
        .collect::<std::collections::BTreeMap<_, _>>();
    let report_value = super::mcp_report(env)?;
    let report: McpReportPayload = serde_json::from_value(report_value).unwrap_or_default();
    let (count, last) = super::session_summary(env)?;
    println!(
        "label\temail\tnote\thas_auth\tlogged_in\tcodex_starts\tauth_health\tlineage_risk\towner_machine\tfresh_here\thot\tmcp_stale\tmcp_candidate\tmcp_rss_mb\tsessions\tlast_session\truntime_health"
    );
    for account in visible_account_names(env)? {
        let meta = read_metadata(&env.metadata_file(&account));
        let auth = auth_map.get(&account).cloned().unwrap_or_default();
        let has_auth = if env.auth_file(&account).exists() {
            "yes"
        } else {
            "no"
        };
        let codex_starts = command_ok(super::codex_env_command(env, &account)?.arg("--version"))?;
        let logged_in = command_logged_in(
            super::codex_env_command(env, &account)?
                .arg("login")
                .arg("status"),
        )?;
        let account_metrics = report
            .summary
            .accounts
            .get(&account)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let stale = account_metrics
            .get("stale")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let candidate = account_metrics
            .get("candidate_stale")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let rss_mb = account_metrics
            .get("rss_kb")
            .and_then(Value::as_f64)
            .map(|value| value / 1024.0)
            .unwrap_or(0.0);
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{rss_mb:.1}\t{}\t{}\t{}",
            if meta.label.is_empty() {
                &account
            } else {
                &meta.label
            },
            meta.email,
            meta.note,
            has_auth,
            yes_no(logged_in),
            yes_no(codex_starts),
            auth.status.unwrap_or_else(|| "-".to_string()),
            if auth.lineage_risk.is_empty() {
                "-".to_string()
            } else {
                auth.lineage_risk
            },
            if auth.owner_machine.is_empty() {
                "-".to_string()
            } else {
                auth.owner_machine
            },
            yes_no(auth.fresh_here),
            yes_no(auth.hot),
            stale,
            candidate,
            count,
            last,
            runtime.status_for_account(&account)
        );
    }
    Ok(())
}

fn command_ok(command: &mut Command) -> Result<bool> {
    Ok(command.output()?.status.success())
}

fn command_logged_in(command: &mut Command) -> Result<bool> {
    let output = command.output()?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(text.to_ascii_lowercase().contains("logged in"))
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}
