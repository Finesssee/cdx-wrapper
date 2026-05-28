use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use chrono::{Local, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    Env,
    accounts::{
        Account, discover, discover_all, normalize_lane_key, quarantine_account,
        update_account_plan,
    },
    launch::{
        LaunchLock, activate_account, active_lock_metadata, auth_error_is_invalidated,
        ensure_shared_codex, reconcile_active_account_auth,
    },
};
use crate::provider_env::scrub_provider_env;
use crate::resolve_real_codex_bin;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageSnapshot {
    pub schema_version: u32,
    pub account: String,
    pub source: String,
    pub captured_at: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub stale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_identity: Option<UsageAccountIdentity>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rate_limits: Vec<UsageRateLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<Value>,
    pub raw_summary: Option<String>,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UsageAccountIdentity {
    pub auth_mode: Option<String>,
    pub email: Option<String>,
    pub plan_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UsageRateWindow {
    pub used_percent: Option<f64>,
    pub remaining_percent: Option<f64>,
    pub window_duration_mins: Option<i64>,
    pub resets_at: Option<String>,
    pub resets_at_unix: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UsageRateLimit {
    pub limit_id: Option<String>,
    pub limit_name: Option<String>,
    pub plan_type: Option<String>,
    pub primary: Option<UsageRateWindow>,
    pub secondary: Option<UsageRateWindow>,
    pub rate_limit_reached_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageAllReport {
    pub active_restored_to: Option<String>,
    pub total_accounts_all: usize,
    pub usable_accounts: usize,
    pub quarantined_or_nonusable: usize,
    pub rows: Vec<UsageAllRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageAllRow {
    pub account: String,
    pub email: String,
    pub plan: String,
    pub state: String,
    pub source: Option<String>,
    pub five_hour_left: Option<String>,
    pub five_hour_reset_local: Option<String>,
    pub five_hour_reset_unix: Option<i64>,
    pub seven_day_left: Option<String>,
    pub seven_day_reset_local: Option<String>,
    pub seven_day_reset_unix: Option<i64>,
    pub error: Option<String>,
}

pub fn run_active_usage(env: &Env, json: bool) -> Result<i32> {
    ensure_shared_codex(env)?;
    let account = active_account(env).ok_or_else(|| anyhow!("no active account recorded yet"))?;
    match LaunchLock::acquire(env, &account, "cdxusage") {
        Ok(_lock) => {
            let snapshot = capture_usage(env, &account)?;
            write_cache(env, &account, &snapshot)?;
            reconcile_account_plan_from_snapshot(env, &account, &snapshot)?;
            print_snapshot(&snapshot, json)?;
            Ok(if snapshot.error.is_some() { 1 } else { 0 })
        }
        Err(_) => run_usage_while_locked(env, &account, json),
    }
}

pub fn run_all_usage(env: &Env, json: bool) -> Result<i32> {
    let report = probe_all_usage_live(env)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_all_usage_report(&report);
    }
    Ok(0)
}

pub fn run_all_usage_cached(env: &Env, json: bool) -> Result<i32> {
    let report = probe_all_usage_cached(env)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_all_usage_report(&report);
    }
    Ok(0)
}

pub fn probe_active_usage_live(env: &Env) -> Result<UsageSnapshot> {
    ensure_shared_codex(env)?;
    let account = active_account(env).ok_or_else(|| anyhow!("no active account recorded yet"))?;
    match LaunchLock::acquire(env, &account, "cdxusage") {
        Ok(_lock) => {
            let snapshot = capture_usage(env, &account)?;
            write_cache(env, &account, &snapshot)?;
            reconcile_account_plan_from_snapshot(env, &account, &snapshot)?;
            Ok(snapshot)
        }
        Err(_) if lock_belongs_to_account(env, &account) => {
            let snapshot = capture_current_shared_usage(env, &account)?;
            write_cache(env, &account, &snapshot)?;
            reconcile_account_plan_from_snapshot(env, &account, &snapshot)?;
            Ok(snapshot)
        }
        Err(err) => Err(err),
    }
}

pub fn probe_account_usage_live(env: &Env, account: &str) -> Result<UsageSnapshot> {
    ensure_shared_codex(env)?;
    let snapshot = capture_usage_isolated(env, account)?;
    write_cache(env, account, &snapshot)?;
    reconcile_account_plan_from_snapshot(env, account, &snapshot)?;
    Ok(snapshot)
}

pub fn probe_all_usage_live(env: &Env) -> Result<UsageAllReport> {
    ensure_shared_codex(env)?;
    let restore = active_account(env);
    let all_accounts = discover_all(env)?;
    let accounts = discover(env)?;
    let mut rows = Vec::new();
    for account in &accounts {
        match capture_usage_isolated(env, &account.key) {
            Ok(snapshot) => {
                write_cache(env, &account.key, &snapshot)?;
                reconcile_account_plan_from_snapshot(env, &account.key, &snapshot)?;
                let account = refreshed_account(env, account);
                rows.push(usage_all_row(&account, Some(&snapshot), None));
            }
            Err(err) => {
                let error = err.to_string();
                if auth_error_is_invalidated(&error) {
                    quarantine_account(env, &account.key, "auth_expired", None)?;
                }
                let account = refreshed_account(env, account);
                rows.push(usage_all_row(&account, None, Some(error)));
            }
        }
    }
    let usable_accounts = rows.iter().filter(|row| row.state == "usable").count();
    let total_accounts_all = discover_all(env)?.len().max(all_accounts.len());
    Ok(UsageAllReport {
        active_restored_to: restore,
        total_accounts_all,
        usable_accounts,
        quarantined_or_nonusable: total_accounts_all.saturating_sub(usable_accounts),
        rows,
    })
}

fn refreshed_account(env: &Env, account: &Account) -> Account {
    discover_all(env)
        .ok()
        .and_then(|accounts| {
            accounts
                .into_iter()
                .find(|candidate| candidate.key == account.key)
        })
        .unwrap_or_else(|| account.clone())
}

pub fn probe_all_usage_cached(env: &Env) -> Result<UsageAllReport> {
    let all_accounts = discover_all(env)?;
    let accounts = discover(env)?;
    let mut rows = Vec::new();
    for account in &accounts {
        match read_cache(env, &account.key) {
            Some(snapshot) => rows.push(usage_all_row(account, Some(&snapshot), None)),
            None => rows.push(usage_all_row(
                account,
                None,
                Some("no cached usage".to_string()),
            )),
        }
    }
    Ok(UsageAllReport {
        active_restored_to: active_account(env),
        total_accounts_all: all_accounts.len(),
        usable_accounts: accounts.len(),
        quarantined_or_nonusable: all_accounts.len().saturating_sub(accounts.len()),
        rows,
    })
}

fn run_usage_while_locked(env: &Env, account: &str, json: bool) -> Result<i32> {
    if lock_belongs_to_account(env, account)
        && let Ok(snapshot) = capture_current_shared_usage(env, account)
    {
        write_cache(env, account, &snapshot)?;
        reconcile_account_plan_from_snapshot(env, account, &snapshot)?;
        print_snapshot(&snapshot, json)?;
        return Ok(if snapshot.error.is_some() { 1 } else { 0 });
    }

    if let Some(mut snapshot) = read_cache(env, account) {
        validate_cached_snapshot_identity(env, account, &snapshot)?;
        snapshot.stale = true;
        snapshot.stale_reason = Some("cdx session is active".to_string());
        if !snapshot.rate_limits.is_empty() {
            snapshot.raw_summary = Some(render_snapshot_summary(&snapshot));
        }
        if json {
            println!("{}", serde_json::to_string_pretty(&snapshot)?);
        } else {
            println!(
                "{}",
                snapshot
                    .raw_summary
                    .as_deref()
                    .unwrap_or("usage unavailable while cdx session is active")
            );
            println!("stale: cdx session is active");
        }
        return Ok(0);
    }
    bail!("usage unavailable while cdx session is active");
}

fn lock_belongs_to_account(env: &Env, account: &str) -> bool {
    active_lock_metadata(env)
        .and_then(|metadata| metadata.account)
        .is_some_and(|locked_account| locked_account == account)
}

fn capture_usage(env: &Env, account_key: &str) -> Result<UsageSnapshot> {
    reconcile_active_account_auth(env)?;
    let account = discover_all(env)?
        .into_iter()
        .find(|account| account.key == account_key)
        .ok_or_else(|| anyhow!("active account not found: {account_key}"))?;
    activate_account(env, &account)?;

    let captured_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);

    match run_app_server_usage(env) {
        Ok(report) => {
            let raw_summary = render_app_server_summary(&report);
            Ok(UsageSnapshot {
                schema_version: 2,
                account: account_key.to_string(),
                source: "app_server_rpc".to_string(),
                captured_at,
                stale: false,
                stale_reason: None,
                account_identity: report.account_identity,
                rate_limits: report.rate_limits,
                credits: report.credits,
                raw_summary: Some(raw_summary),
                error: None,
                fallback_error: None,
            })
        }
        Err(rpc_err) => {
            let mut snapshot = UsageSnapshot {
                schema_version: 2,
                account: account_key.to_string(),
                source: "status_stdin_fallback".to_string(),
                captured_at,
                stale: false,
                stale_reason: None,
                account_identity: None,
                rate_limits: Vec::new(),
                credits: None,
                raw_summary: None,
                error: None,
                fallback_error: Some(rpc_err.to_string()),
            };
            match run_status_command(env) {
                Ok(output) => {
                    let summary = summarize_status_output(&output);
                    if summary.is_empty() {
                        snapshot.error = Some(format!(
                            "app-server RPC failed: {rpc_err}; status output was empty or unparseable"
                        ));
                        snapshot.raw_summary = Some(output);
                    } else {
                        snapshot.raw_summary = Some(summary);
                    }
                }
                Err(status_err) => {
                    snapshot.error = Some(format!(
                        "app-server RPC failed: {rpc_err}; status fallback failed: {status_err}"
                    ));
                }
            }
            Ok(snapshot)
        }
    }
}

fn capture_usage_isolated(env: &Env, account_key: &str) -> Result<UsageSnapshot> {
    let account = discover_all(env)?
        .into_iter()
        .find(|account| account.key == account_key)
        .ok_or_else(|| anyhow!("active account not found: {account_key}"))?;
    let temp_home = create_temp_usage_home(env)?;
    let result = (|| {
        fs::copy(&account.auth_file, temp_home.join("auth.json")).with_context(|| {
            format!(
                "failed to copy {} into isolated usage home",
                account.auth_file.display()
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                temp_home.join("auth.json"),
                fs::Permissions::from_mode(0o600),
            )?;
        }
        let captured_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let report = run_app_server_usage_for_home(&temp_home)?;
        let raw_summary = render_app_server_summary(&report);
        Ok(UsageSnapshot {
            schema_version: 2,
            account: account_key.to_string(),
            source: "app_server_rpc".to_string(),
            captured_at,
            stale: false,
            stale_reason: None,
            account_identity: report.account_identity,
            rate_limits: report.rate_limits,
            credits: report.credits,
            raw_summary: Some(raw_summary),
            error: None,
            fallback_error: None,
        })
    })();
    let cleanup = cleanup_temp_usage_home(&temp_home);
    match (result, cleanup) {
        (Ok(snapshot), Ok(())) => Ok(snapshot),
        (Err(err), Ok(())) => Err(err),
        (Ok(snapshot), Err(err)) => {
            eprintln!(
                "cdxusage: warning: temp usage home was left at {}: {err}",
                temp_home.display()
            );
            Ok(snapshot)
        }
        (Err(err), Err(cleanup_err)) => {
            eprintln!(
                "cdxusage: warning: temp usage home was left at {}: {cleanup_err}",
                temp_home.display()
            );
            Err(err)
        }
    }
}

fn create_temp_usage_home(env: &Env) -> Result<std::path::PathBuf> {
    let dir = env
        .shared_codex_dir
        .join("tmp")
        .join(format!("cdx-usage-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

fn cleanup_temp_usage_home(path: &Path) -> std::io::Result<()> {
    let mut first_error = None;
    for _ in 0..10 {
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
                thread::sleep(Duration::from_millis(250));
            }
        }
    }
    Err(first_error
        .unwrap_or_else(|| std::io::Error::other(format!("failed to remove {}", path.display()))))
}

fn capture_current_shared_usage(env: &Env, account_key: &str) -> Result<UsageSnapshot> {
    let captured_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let report = run_app_server_usage(env)?;
    let raw_summary = render_app_server_summary(&report);
    Ok(UsageSnapshot {
        schema_version: 2,
        account: account_key.to_string(),
        source: "app_server_rpc".to_string(),
        captured_at,
        stale: false,
        stale_reason: None,
        account_identity: report.account_identity,
        rate_limits: report.rate_limits,
        credits: report.credits,
        raw_summary: Some(raw_summary),
        error: None,
        fallback_error: None,
    })
}

fn usage_all_row(
    account: &Account,
    snapshot: Option<&UsageSnapshot>,
    error: Option<String>,
) -> UsageAllRow {
    let codex = snapshot.and_then(codex_rate_limit);
    let primary = codex.and_then(|limit| limit.primary.as_ref());
    let secondary = codex.and_then(|limit| limit.secondary.as_ref());
    let identity = snapshot.and_then(|snapshot| snapshot.account_identity.as_ref());
    let plan = identity
        .and_then(|identity| identity.plan_type.clone())
        .unwrap_or_else(|| account.metadata.lane_key.trim().to_string());
    let error = error.or_else(|| snapshot.and_then(|snapshot| snapshot.error.clone()));
    let state = account_state_from_plan_and_error(account, &plan, error.as_deref());
    UsageAllRow {
        account: account.key.clone(),
        email: identity
            .and_then(|identity| identity.email.clone())
            .unwrap_or_else(|| account.metadata.email.trim().to_string()),
        state,
        plan,
        source: snapshot.map(|snapshot| snapshot.source.clone()),
        five_hour_left: primary
            .and_then(|window| window.remaining_percent.map(render_percent_label)),
        five_hour_reset_local: primary.and_then(local_reset_time),
        five_hour_reset_unix: primary.and_then(|window| window.resets_at_unix),
        seven_day_left: secondary
            .and_then(|window| window.remaining_percent.map(render_percent_label)),
        seven_day_reset_local: secondary.and_then(local_reset_time),
        seven_day_reset_unix: secondary.and_then(|window| window.resets_at_unix),
        error,
    }
}

pub fn codex_rate_limit(snapshot: &UsageSnapshot) -> Option<&UsageRateLimit> {
    snapshot
        .rate_limits
        .iter()
        .find(|limit| {
            limit
                .limit_id
                .as_deref()
                .is_some_and(|value| value.eq_ignore_ascii_case("codex"))
        })
        .or_else(|| snapshot.rate_limits.first())
}

pub fn local_reset_time(window: &UsageRateWindow) -> Option<String> {
    if let Some(epoch) = window.resets_at_unix {
        return Local
            .timestamp_opt(epoch, 0)
            .single()
            .map(|time| time.format("%b %d %H:%M").to_string());
    }
    let value = window.resets_at.as_ref()?;
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|time| time.with_timezone(&Local).format("%b %d %H:%M").to_string())
}

fn account_state_from_plan_and_error(
    account: &Account,
    plan_type: &str,
    error: Option<&str>,
) -> String {
    let quarantine_reason = account.metadata.quarantine_reason.trim();
    let plan = normalize_lane_key(plan_type);
    if plan == "free" {
        "quarantined:subscription_inactive".to_string()
    } else if !quarantine_reason.is_empty() {
        format!("quarantined:{quarantine_reason}")
    } else if error.is_some_and(auth_error_is_invalidated) {
        "quarantined:auth_expired".to_string()
    } else if !account.metadata.imported_from.trim().is_empty()
        || matches!(
            account
                .metadata
                .auth_source
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "cliproxy_import" | "bootstrap_import"
        )
    {
        "imported".to_string()
    } else {
        "usable".to_string()
    }
}

fn print_all_usage_report(report: &UsageAllReport) {
    println!(
        "accounts: {} usable / {} total ({} quarantined or nonusable)",
        report.usable_accounts, report.total_accounts_all, report.quarantined_or_nonusable
    );
    if let Some(active) = &report.active_restored_to {
        println!("active restored to: {active}");
    }
    println!(
        "{:<42}  {:<8}  {:>5}  {:<12}  {:>5}  {:<12}  source",
        "account", "plan", "5h", "reset", "7d", "reset"
    );
    for row in &report.rows {
        println!(
            "{:<42}  {:<8}  {:>5}  {:<12}  {:>5}  {:<12}  {}",
            row.account,
            empty_dash(&row.plan),
            row.five_hour_left.as_deref().unwrap_or("?"),
            row.five_hour_reset_local.as_deref().unwrap_or("?"),
            row.seven_day_left.as_deref().unwrap_or("?"),
            row.seven_day_reset_local.as_deref().unwrap_or("?"),
            row.error
                .as_deref()
                .unwrap_or(row.source.as_deref().unwrap_or("?"))
        );
    }
}

fn empty_dash(value: &str) -> &str {
    if value.trim().is_empty() { "-" } else { value }
}

fn render_percent_label(value: f64) -> String {
    format!("{}%", render_percent(value))
}

#[derive(Debug, Clone, Default)]
pub struct AppServerUsageReport {
    pub account_identity: Option<UsageAccountIdentity>,
    pub rate_limits: Vec<UsageRateLimit>,
    pub credits: Option<Value>,
}

fn run_app_server_usage(env: &Env) -> Result<AppServerUsageReport> {
    run_app_server_usage_for_home(&env.shared_codex_dir)
}

pub fn run_app_server_usage_for_home(codex_home: &Path) -> Result<AppServerUsageReport> {
    let codex = resolve_real_codex_bin()
        .or_else(|| which::which("codex").ok())
        .context("failed to locate codex")?;
    run_app_server_usage_for_home_with_codex(codex_home, &codex)
}

pub fn run_app_server_usage_for_home_with_codex(
    codex_home: &Path,
    codex: &Path,
) -> Result<AppServerUsageReport> {
    let mut command = Command::new(codex);
    scrub_provider_env(&mut command);
    command
        .env("CODEX_HOME", codex_home)
        .env_remove("CODEX_SQLITE_HOME")
        .arg("-c")
        .arg(r#"cli_auth_credentials_store="file""#)
        .arg("-c")
        .arg(r#"model="gpt-5.5""#)
        .arg("-c")
        .arg(r#"model_reasoning_effort="medium""#)
        .arg("-c")
        .arg(r#"service_tier="flex""#)
        .arg("-c")
        .arg("features.fast_mode=false")
        .arg("-c")
        .arg("notice.fast_default_opt_out=true")
        .arg("-c")
        .arg("check_for_update_on_startup=false");

    let mut rpc = AppServerRpcSession::spawn(command)?;
    rpc.initialize("cdx-wrapper", env!("CARGO_PKG_VERSION"))?;
    let account_value = rpc.request("account/read", json!({ "refreshToken": false }))?;
    let rate_limits_value = rpc.request("account/rateLimits/read", json!({}))?;

    let report = AppServerUsageReport {
        account_identity: parse_account_identity(account_value.get("account")),
        rate_limits: parse_rate_limits_response(&rate_limits_value),
        credits: rate_limits_value
            .get("credits")
            .cloned()
            .or_else(|| rate_limits_value.pointer("/rateLimits/credits").cloned()),
    };
    if report.rate_limits.is_empty() {
        bail!("app-server returned no rate limits");
    }
    Ok(report)
}

pub fn report_plan_type(report: &AppServerUsageReport) -> Option<String> {
    report
        .account_identity
        .as_ref()
        .and_then(|identity| nonempty_string(identity.plan_type.as_deref()))
        .or_else(|| {
            report
                .rate_limits
                .iter()
                .find_map(|limit| nonempty_string(limit.plan_type.as_deref()))
        })
}

pub fn snapshot_plan_type(snapshot: &UsageSnapshot) -> Option<String> {
    snapshot
        .account_identity
        .as_ref()
        .and_then(|identity| nonempty_string(identity.plan_type.as_deref()))
        .or_else(|| {
            snapshot
                .rate_limits
                .iter()
                .find_map(|limit| nonempty_string(limit.plan_type.as_deref()))
        })
}

fn nonempty_string(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn reconcile_account_plan_from_snapshot(
    env: &Env,
    account: &str,
    snapshot: &UsageSnapshot,
) -> Result<()> {
    if snapshot
        .error
        .as_deref()
        .is_some_and(auth_error_is_invalidated)
    {
        quarantine_account(env, account, "auth_expired", None)?;
        return Ok(());
    }
    let Some(plan_type) = snapshot_plan_type(snapshot) else {
        return Ok(());
    };
    let lane_key = normalize_lane_key(&plan_type);
    if lane_key == "free" {
        quarantine_account(env, account, "subscription_inactive", Some(&plan_type))?;
        return Ok(());
    }
    if !lane_key.is_empty() && lane_key != "unknown" {
        update_account_plan(env, account, &plan_type, &lane_key)?;
    }
    Ok(())
}

struct AppServerRpcSession {
    child: Child,
    stdin: ChildStdin,
    receiver: mpsc::Receiver<Result<Value, String>>,
    next_id: u64,
    timeout: Duration,
}

impl AppServerRpcSession {
    fn spawn(mut command: Command) -> Result<Self> {
        let mut child = command
            .args(["-s", "read-only", "-a", "untrusted", "app-server"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to start codex app-server usage probe")?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("missing app-server stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("missing app-server stdout"))?;
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) if line.trim().is_empty() => continue,
                    Ok(line) => {
                        let parsed = serde_json::from_str(line.trim_end())
                            .map_err(|err| format!("failed to parse app-server JSON: {err}"));
                        if sender.send(parsed).is_err() {
                            return;
                        }
                    }
                    Err(err) => {
                        let _ =
                            sender.send(Err(format!("failed to read app-server output: {err}")));
                        return;
                    }
                }
            }
            let _ = sender.send(Err("codex app-server closed stdout".to_string()));
        });
        Ok(Self {
            child,
            stdin,
            receiver,
            next_id: 1,
            timeout: usage_timeout(),
        })
    }

    fn initialize(&mut self, client_name: &str, client_version: &str) -> Result<()> {
        let _ = self.request(
            "initialize",
            json!({
                "clientInfo": {
                    "name": client_name,
                    "version": client_version,
                },
                "capabilities": Value::Null,
            }),
        )?;
        self.notify("initialized", json!({}))
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({
            "id": id,
            "method": method,
            "params": params,
        }))?;
        loop {
            let message = self
                .receiver
                .recv_timeout(self.timeout)
                .map_err(|_| anyhow!("app-server {method} timed out"))?
                .map_err(anyhow::Error::msg)?;
            if message.get("method").is_some() && message.get("id").is_none() {
                continue;
            }
            if message.get("id").and_then(value_as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                bail!("app-server {method} failed: {}", compact_json(error));
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(json!({
            "method": method,
            "params": params,
        }))
    }

    fn send(&mut self, payload: Value) -> Result<()> {
        self.stdin
            .write_all(serde_json::to_string(&payload)?.as_bytes())?;
        self.stdin.write_all(b"\n")?;
        self.stdin.flush()?;
        Ok(())
    }
}

impl Drop for AppServerRpcSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn parse_account_identity(value: Option<&Value>) -> Option<UsageAccountIdentity> {
    let object = value?.as_object()?;
    Some(UsageAccountIdentity {
        auth_mode: object
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_string),
        email: object
            .get("email")
            .and_then(Value::as_str)
            .map(|value| value.to_ascii_lowercase()),
        plan_type: object
            .get("planType")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn parse_rate_limits_response(value: &Value) -> Vec<UsageRateLimit> {
    let mut limits = BTreeMap::<String, UsageRateLimit>::new();
    if let Some(map) = value.get("rateLimitsByLimitId").and_then(Value::as_object) {
        for (key, value) in map {
            if let Some(limit) = parse_rate_limit(value) {
                limits.insert(key.clone(), limit);
            }
        }
    }
    if let Some(limit) = value.get("rateLimits").and_then(parse_rate_limit) {
        let key = limit
            .limit_id
            .clone()
            .unwrap_or_else(|| "rateLimits".to_string());
        limits.entry(key).or_insert(limit);
    }
    limits.into_values().collect()
}

fn parse_rate_limit(value: &Value) -> Option<UsageRateLimit> {
    let object = value.as_object()?;
    Some(UsageRateLimit {
        limit_id: object
            .get("limitId")
            .and_then(Value::as_str)
            .map(str::to_string),
        limit_name: object
            .get("limitName")
            .and_then(Value::as_str)
            .map(str::to_string),
        plan_type: object
            .get("planType")
            .and_then(Value::as_str)
            .map(str::to_string),
        primary: object.get("primary").and_then(parse_rate_window),
        secondary: object.get("secondary").and_then(parse_rate_window),
        rate_limit_reached_type: object
            .get("rateLimitReachedType")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn parse_rate_window(value: &Value) -> Option<UsageRateWindow> {
    let object = value.as_object()?;
    let used_percent = object.get("usedPercent").and_then(value_as_f64);
    Some(UsageRateWindow {
        used_percent,
        remaining_percent: used_percent.map(|value| 100.0 - value),
        window_duration_mins: object.get("windowDurationMins").and_then(value_as_i64),
        resets_at: object
            .get("resetsAt")
            .and_then(value_as_i64)
            .and_then(epoch_seconds_to_rfc3339),
        resets_at_unix: object.get("resetsAt").and_then(value_as_i64),
    })
}

fn render_app_server_summary(report: &AppServerUsageReport) -> String {
    render_summary(
        report.account_identity.as_ref(),
        &report.rate_limits,
        report.credits.as_ref(),
    )
}

fn render_snapshot_summary(snapshot: &UsageSnapshot) -> String {
    render_summary(
        snapshot.account_identity.as_ref(),
        &snapshot.rate_limits,
        snapshot.credits.as_ref(),
    )
}

fn render_summary(
    account_identity: Option<&UsageAccountIdentity>,
    rate_limits: &[UsageRateLimit],
    credits: Option<&Value>,
) -> String {
    let mut lines = Vec::new();
    if let Some(identity) = account_identity {
        if let Some(plan) = &identity.plan_type {
            lines.push(format!("Plan: {}", display_plan_type(plan)));
        }
        if let Some(email) = &identity.email {
            lines.push(format!("Account: {email}"));
        }
    }
    for limit in rate_limits {
        let label = limit
            .limit_name
            .as_deref()
            .or(limit.limit_id.as_deref())
            .unwrap_or("codex");
        if let Some(primary) = &limit.primary {
            lines.push(render_window_line(label, "primary", primary));
        }
        if let Some(secondary) = &limit.secondary {
            lines.push(render_window_line(label, "secondary", secondary));
        }
        if let Some(reached) = &limit.rate_limit_reached_type {
            lines.push(format!("{label} reached: {reached}"));
        }
    }
    if let Some(credits) = credits {
        if !credits_are_empty(credits) {
            lines.push(format!("Credits: {}", compact_json(credits)));
        }
    }
    lines.join("\n")
}

fn display_plan_type(plan: &str) -> &str {
    match plan {
        "team" => "Business",
        value => value,
    }
}

fn render_window_line(label: &str, slot: &str, window: &UsageRateWindow) -> String {
    let display_label = display_limit_label(label, slot, window.window_duration_mins);
    let mut line = display_label.to_string();
    if let Some(percent) = window.remaining_percent {
        line.push_str(&format!(": {}% left", render_percent(percent)));
    } else if let Some(percent) = window.used_percent {
        line.push_str(&format!(": {}% used", render_percent(percent)));
    }
    if let Some(reset) = render_reset_time(window.resets_at_unix) {
        line.push_str(&format!(" (resets {reset})"));
    } else if let Some(resets_at) = &window.resets_at {
        line.push_str(&format!(" (resets {resets_at})"));
    }
    line
}

fn display_limit_label(label: &str, slot: &str, window_minutes: Option<i64>) -> String {
    match window_minutes {
        Some(300) => "5h limit".to_string(),
        Some(10080) => "Weekly limit".to_string(),
        _ => format!("{label} {slot}"),
    }
}

fn render_reset_time(epoch_seconds: Option<i64>) -> Option<String> {
    let reset = Local.timestamp_opt(epoch_seconds?, 0).single()?;
    let now = Local::now();
    if reset.date_naive() == now.date_naive() {
        Some(reset.format("%H:%M").to_string())
    } else {
        Some(reset.format("%H:%M on %-d %b").to_string())
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn credits_are_empty(value: &Value) -> bool {
    value.get("balance").is_some_and(Value::is_null)
        && value.get("hasCredits").and_then(Value::as_bool) == Some(false)
        && value.get("unlimited").and_then(Value::as_bool) == Some(false)
}

fn render_percent(value: f64) -> String {
    if (value.fract()).abs() < f64::EPSILON {
        format!("{}", value as i64)
    } else {
        format!("{value:.1}")
    }
}

fn usage_timeout() -> Duration {
    Duration::from_secs(
        std::env::var("CDX_USAGE_TIMEOUT_SECONDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(15),
    )
}

fn value_as_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_f64().map(|value| value as i64))
}

fn value_as_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_i64().map(|value| value.max(0) as u64))
}

fn value_as_f64(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_i64().map(|value| value as f64))
        .or_else(|| value.as_u64().map(|value| value as f64))
}

fn epoch_seconds_to_rfc3339(value: i64) -> Option<String> {
    chrono::DateTime::<Utc>::from_timestamp(value, 0).map(|time| time.to_rfc3339())
}

fn compact_json(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_string();
    }
    serde_json::to_string(value).unwrap_or_else(|_| "unknown".to_string())
}

fn run_status_command(env: &Env) -> Result<String> {
    let codex = resolve_real_codex_bin()
        .or_else(|| which::which("codex").ok())
        .context("failed to locate codex")?;
    let mut command = Command::new(codex);
    scrub_provider_env(&mut command);
    command
        .env("HOME", &env.base_home)
        .env("CODEX_HOME", &env.shared_codex_dir)
        .env_remove("CODEX_SQLITE_HOME")
        .arg("-c")
        .arg(r#"cli_auth_credentials_store="file""#)
        .arg("-c")
        .arg(r#"model="gpt-5.5""#)
        .arg("-c")
        .arg(r#"model_reasoning_effort="medium""#)
        .arg("-c")
        .arg(r#"service_tier="flex""#)
        .arg("-c")
        .arg("features.fast_mode=false")
        .arg("-c")
        .arg("notice.fast_default_opt_out=true")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(b"/status\n/quit\n")?;
    }
    let timeout = usage_timeout();
    let started = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            let output = child.wait_with_output()?;
            let mut text = String::from_utf8_lossy(&output.stdout).to_string();
            if text.trim().is_empty() {
                text = String::from_utf8_lossy(&output.stderr).to_string();
            }
            return Ok(text);
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            bail!("status probe timed out");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn summarize_status_output(output: &str) -> String {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("limit")
                || lower.contains("usage")
                || lower.contains("reset")
                || lower.contains("credit")
                || lower.contains("plan")
                || lower.contains("window")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn active_account(env: &Env) -> Option<String> {
    fs::read_to_string(env.accounts_root.join(".active_account"))
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn cache_file(env: &Env, account: &str) -> std::path::PathBuf {
    env.accounts_root.join(account).join(".codex-usage.json")
}

fn write_cache(env: &Env, account: &str, snapshot: &UsageSnapshot) -> Result<()> {
    let path = cache_file(env, account);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    crate::atomic_write::atomic_write_bytes(
        &path,
        format!("{}\n", serde_json::to_string_pretty(snapshot)?).as_bytes(),
    )?;
    append_usage_history(env, account, snapshot)
}

fn read_cache(env: &Env, account: &str) -> Option<UsageSnapshot> {
    serde_json::from_str(&fs::read_to_string(cache_file(env, account)).ok()?).ok()
}

fn history_file(env: &Env, account: &str) -> std::path::PathBuf {
    env.accounts_root
        .join(account)
        .join(".cdx-usage-history.jsonl")
}

fn append_usage_history(env: &Env, account: &str, snapshot: &UsageSnapshot) -> Result<()> {
    let path = history_file(env, account);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let codex = codex_rate_limit(snapshot);
    let primary = codex.and_then(|limit| limit.primary.as_ref());
    let secondary = codex.and_then(|limit| limit.secondary.as_ref());
    let row = json!({
        "schema_version": 1,
        "account": account,
        "captured_at": snapshot.captured_at,
        "source": snapshot.source,
        "five_hour_left": primary.and_then(|window| window.remaining_percent),
        "five_hour_reset_local": primary.and_then(local_reset_time),
        "five_hour_reset_unix": primary.and_then(|window| window.resets_at_unix),
        "seven_day_left": secondary.and_then(|window| window.remaining_percent),
        "seven_day_reset_local": secondary.and_then(local_reset_time),
        "seven_day_reset_unix": secondary.and_then(|window| window.resets_at_unix),
        "error": snapshot.error,
    });
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{}", serde_json::to_string(&row)?)?;
    Ok(())
}

pub fn cached_snapshot_identity_status(env: &Env, account: &str) -> UsageCacheIdentityStatus {
    let Some(snapshot) = read_cache(env, account) else {
        return UsageCacheIdentityStatus::Missing;
    };
    match validate_cached_snapshot_identity(env, account, &snapshot) {
        Ok(()) => UsageCacheIdentityStatus::Matches {
            email: snapshot
                .account_identity
                .as_ref()
                .and_then(|identity| identity.email.clone()),
            captured_at: snapshot.captured_at,
        },
        Err(err) => UsageCacheIdentityStatus::Mismatch(err.to_string()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageCacheIdentityStatus {
    Missing,
    Matches {
        email: Option<String>,
        captured_at: String,
    },
    Mismatch(String),
}

fn validate_cached_snapshot_identity(
    env: &Env,
    account: &str,
    snapshot: &UsageSnapshot,
) -> Result<()> {
    if snapshot.account != account {
        bail!(
            "usage cache identity mismatch: cache belongs to account {}, active account is {account}",
            snapshot.account
        );
    }
    let expected_email = discover_all(env)?
        .into_iter()
        .find(|candidate| candidate.key == account)
        .map(|candidate| candidate.metadata.email.trim().to_ascii_lowercase())
        .filter(|email| !email.is_empty());
    let cached_email = snapshot
        .account_identity
        .as_ref()
        .and_then(|identity| identity.email.as_deref())
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .filter(|email| !email.is_empty());
    if let (Some(expected_email), Some(cached_email)) = (expected_email, cached_email)
        && expected_email != cached_email
    {
        bail!(
            "usage cache identity mismatch: cache email {cached_email} does not match account {account} email {expected_email}"
        );
    }
    Ok(())
}

fn print_snapshot(snapshot: &UsageSnapshot, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(snapshot)?);
        return Ok(());
    }
    if let Some(summary) = &snapshot.raw_summary {
        println!("{summary}");
    }
    if let Some(error) = &snapshot.error {
        eprintln!("usage unavailable: {error}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_env(name: &str) -> Env {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdx-v2-usage-{name}-{nonce}"));
        Env {
            base_home: base.clone(),
            accounts_root: base.join(".codex-accounts"),
            shared_codex_dir: base.join(".codex-cli"),
            shared_auth_file: base.join(".codex-cli/auth.json"),
            session_index_file: base.join(".codex-cli/session_index.jsonl"),
        }
    }

    fn write_executable(path: &std::path::Path, body: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, body).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    #[test]
    fn summarize_status_keeps_usage_lines() {
        assert_eq!(
            summarize_status_output("hello\n5h limit: 20% used\nresets in 2h\n"),
            "5h limit: 20% used\nresets in 2h"
        );
    }

    #[test]
    fn parses_structured_rate_limits_response() {
        let value = json!({
            "rateLimits": {
                "limitId": "codex",
                "planType": "pro",
                "primary": {
                    "usedPercent": 12.5,
                    "windowDurationMins": 300,
                    "resetsAt": 1775167629
                },
                "secondary": {
                    "usedPercent": 44,
                    "windowDurationMins": 10080,
                    "resetsAt": 1775500000
                }
            },
            "rateLimitsByLimitId": {
                "codex": {
                    "limitId": "codex",
                    "planType": "pro",
                    "primary": {
                        "usedPercent": 12.5,
                        "windowDurationMins": 300,
                        "resetsAt": 1775167629
                    }
                }
            }
        });

        let limits = parse_rate_limits_response(&value);

        assert_eq!(limits.len(), 1);
        assert_eq!(limits[0].limit_id.as_deref(), Some("codex"));
        assert_eq!(
            limits[0]
                .primary
                .as_ref()
                .and_then(|window| window.used_percent),
            Some(12.5)
        );
        assert_eq!(
            limits[0]
                .primary
                .as_ref()
                .and_then(|window| window.resets_at_unix),
            Some(1775167629)
        );
    }

    #[test]
    fn render_summary_uses_codex_status_style_labels() {
        let summary = render_summary(
            Some(&UsageAccountIdentity {
                auth_mode: Some("chatgpt".to_string()),
                email: Some("alice@example.com".to_string()),
                plan_type: Some("team".to_string()),
            }),
            &[UsageRateLimit {
                limit_id: Some("codex".to_string()),
                primary: Some(UsageRateWindow {
                    used_percent: Some(0.0),
                    remaining_percent: Some(100.0),
                    window_duration_mins: Some(300),
                    resets_at_unix: Some(1_775_167_629),
                    ..UsageRateWindow::default()
                }),
                secondary: Some(UsageRateWindow {
                    used_percent: Some(42.0),
                    remaining_percent: Some(58.0),
                    window_duration_mins: Some(10080),
                    resets_at_unix: Some(1_775_500_000),
                    ..UsageRateWindow::default()
                }),
                ..UsageRateLimit::default()
            }],
            None,
        );

        assert!(summary.contains("Plan: Business"));
        assert!(summary.contains("5h limit: 100% left"));
        assert!(summary.contains("Weekly limit: 58% left"));
    }

    #[test]
    fn cached_snapshot_identity_status_rejects_wrong_email() {
        let env = test_env("cache-mismatch");
        let account_auth = env.accounts_root.join("alice/.codex/auth.json");
        fs::create_dir_all(account_auth.parent().unwrap()).unwrap();
        fs::write(
            &account_auth,
            "{\"agent_identity\":{\"account_id\":\"acct-alice\"},\"tokens\":{}}\n",
        )
        .unwrap();
        fs::write(
            env.accounts_root.join("alice/.codex-account.json"),
            r#"{"label":"alice","email":"alice@example.com"}"#,
        )
        .unwrap();
        let snapshot = UsageSnapshot {
            schema_version: 2,
            account: "alice".to_string(),
            source: "app_server_rpc".to_string(),
            captured_at: "2026-04-25T00:00:00Z".to_string(),
            stale: false,
            stale_reason: None,
            account_identity: Some(UsageAccountIdentity {
                auth_mode: Some("chatgpt".to_string()),
                email: Some("terry@example.com".to_string()),
                plan_type: Some("team".to_string()),
            }),
            rate_limits: Vec::new(),
            credits: None,
            raw_summary: Some("wrong account".to_string()),
            error: None,
            fallback_error: None,
        };
        write_cache(&env, "alice", &snapshot).unwrap();

        let status = cached_snapshot_identity_status(&env, "alice");

        assert!(matches!(status, UsageCacheIdentityStatus::Mismatch(_)));
        if let UsageCacheIdentityStatus::Mismatch(message) = status {
            assert!(message.contains("terry@example.com"));
            assert!(message.contains("alice@example.com"));
        }
    }

    #[test]
    fn usage_all_row_marks_live_free_plan_as_quarantined() {
        let account = Account {
            key: "alice-plus".to_string(),
            root: PathBuf::from("/tmp/alice-plus"),
            auth_file: PathBuf::from("/tmp/alice-plus/.codex/auth.json"),
            metadata: crate::v2::accounts::AccountMetadata {
                email: "alice@example.com".to_string(),
                lane_key: "plus".to_string(),
                auth_source: "fresh_login".to_string(),
                ..crate::v2::accounts::AccountMetadata::default()
            },
        };
        let snapshot = UsageSnapshot {
            schema_version: 2,
            account: "alice-plus".to_string(),
            source: "app_server_rpc".to_string(),
            captured_at: "2026-05-04T00:00:00Z".to_string(),
            stale: false,
            stale_reason: None,
            account_identity: Some(UsageAccountIdentity {
                auth_mode: Some("chatgpt".to_string()),
                email: Some("alice@example.com".to_string()),
                plan_type: Some("free".to_string()),
            }),
            rate_limits: vec![UsageRateLimit {
                limit_id: Some("codex".to_string()),
                plan_type: Some("free".to_string()),
                primary: Some(UsageRateWindow {
                    remaining_percent: Some(100.0),
                    ..UsageRateWindow::default()
                }),
                ..UsageRateLimit::default()
            }],
            credits: None,
            raw_summary: None,
            error: None,
            fallback_error: None,
        };

        let row = usage_all_row(&account, Some(&snapshot), None);

        assert_eq!(row.plan, "free");
        assert_eq!(row.state, "quarantined:subscription_inactive");
    }

    #[test]
    fn usage_all_row_prefers_live_free_plan_over_stale_auth_expired_quarantine() {
        let account = Account {
            key: "alice-expired-plus".to_string(),
            root: PathBuf::from("/tmp/alice-expired-plus"),
            auth_file: PathBuf::from("/tmp/alice-expired-plus/.codex/auth.json"),
            metadata: crate::v2::accounts::AccountMetadata {
                email: "alice@example.com".to_string(),
                lane_key: "plus".to_string(),
                auth_source: "fresh_login".to_string(),
                quarantine_reason: "auth_expired".to_string(),
                ..crate::v2::accounts::AccountMetadata::default()
            },
        };
        let snapshot = UsageSnapshot {
            schema_version: 2,
            account: "alice-expired-plus".to_string(),
            source: "app_server_rpc".to_string(),
            captured_at: "2026-05-21T00:00:00Z".to_string(),
            stale: false,
            stale_reason: None,
            account_identity: Some(UsageAccountIdentity {
                auth_mode: Some("chatgpt".to_string()),
                email: Some("alice@example.com".to_string()),
                plan_type: Some("free".to_string()),
            }),
            rate_limits: vec![UsageRateLimit {
                limit_id: Some("codex".to_string()),
                plan_type: Some("free".to_string()),
                primary: Some(UsageRateWindow {
                    remaining_percent: Some(100.0),
                    ..UsageRateWindow::default()
                }),
                ..UsageRateLimit::default()
            }],
            credits: None,
            raw_summary: None,
            error: None,
            fallback_error: None,
        };

        let row = usage_all_row(&account, Some(&snapshot), None);

        assert_eq!(row.plan, "free");
        assert_eq!(row.state, "quarantined:subscription_inactive");
    }

    #[test]
    fn usage_all_row_marks_expired_auth_error_as_quarantined() {
        let account = Account {
            key: "alice-expired".to_string(),
            root: PathBuf::from("/tmp/alice-expired"),
            auth_file: PathBuf::from("/tmp/alice-expired/.codex/auth.json"),
            metadata: crate::v2::accounts::AccountMetadata {
                email: "alice@example.com".to_string(),
                lane_key: "team".to_string(),
                auth_source: "fresh_login".to_string(),
                ..crate::v2::accounts::AccountMetadata::default()
            },
        };
        let snapshot = UsageSnapshot {
            schema_version: 2,
            account: "alice-expired".to_string(),
            source: "status_stdin_fallback".to_string(),
            captured_at: "2026-05-05T00:00:00Z".to_string(),
            stale: false,
            stale_reason: None,
            account_identity: None,
            rate_limits: Vec::new(),
            credits: None,
            raw_summary: None,
            error: Some(
                "GET https://chatgpt.com/backend-api/wham/usage failed: 401 Unauthorized; code: token_expired"
                    .to_string(),
            ),
            fallback_error: None,
        };

        let row = usage_all_row(&account, Some(&snapshot), None);

        assert_eq!(row.plan, "team");
        assert_eq!(row.state, "quarantined:auth_expired");
    }

    #[test]
    #[cfg(unix)]
    fn active_usage_prefers_app_server_rpc_and_caches_structured_limits() {
        let _guard = crate::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let env = test_env("capture");
        let account_auth = env.accounts_root.join("alice/.codex/auth.json");
        fs::create_dir_all(account_auth.parent().unwrap()).unwrap();
        fs::write(
            &account_auth,
            "{\"agent_identity\":{\"account_id\":\"acct-alice\"},\"tokens\":{}}\n",
        )
        .unwrap();
        fs::create_dir_all(&env.accounts_root).unwrap();
        fs::write(env.accounts_root.join(".active_account"), "alice\n").unwrap();
        let fake_codex = env.base_home.join("fake-bin/codex");
        write_executable(
            &fake_codex,
            r#"#!/bin/sh
set -eu
if [ "${CODEX_HOME:-}" = "" ]; then exit 2; fi
if [ "${*#*app-server}" != "$*" ]; then
  while IFS= read -r line; do
    case "$line" in
      *'"method":"initialize"'*) printf '%s\n' '{"id":1,"result":{}}' ;;
      *'"method":"account/read"'*) printf '%s\n' '{"id":2,"result":{"account":{"type":"chatgpt","email":"alice@example.com","planType":"pro"}}}' ;;
      *'"method":"account/rateLimits/read"'*) printf '%s\n' '{"id":3,"result":{"rateLimits":{"limitId":"codex","planType":"pro","primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1775167629}},"rateLimitsByLimitId":{"codex":{"limitId":"codex","planType":"pro","primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1775167629}}},"credits":{"balance":"unlimited"}}}' ;;
    esac
  done
  exit 0
fi
cat >/dev/null
printf '%s\n' 'Plan: Pro' '5h limit: 10% used' 'resets in 1h'
"#,
        );
        let previous = std::env::var_os("REAL_CODEX_BIN");
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
        }
        let code = run_active_usage(&env, true).unwrap();
        match previous {
            Some(value) => unsafe { std::env::set_var("REAL_CODEX_BIN", value) },
            None => unsafe { std::env::remove_var("REAL_CODEX_BIN") },
        }

        assert_eq!(code, 0);
        let cache = fs::read_to_string(env.accounts_root.join("alice/.codex-usage.json")).unwrap();
        assert!(cache.contains(r#""source": "app_server_rpc""#));
        assert!(cache.contains(r#""used_percent": 10.0"#));
        assert!(cache.contains("alice@example.com"));
    }

    #[test]
    #[cfg(unix)]
    fn active_usage_refreshes_live_when_same_account_lock_is_held() {
        let _guard = crate::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let env = test_env("same-lock");
        fs::create_dir_all(&env.accounts_root).unwrap();
        fs::write(env.accounts_root.join(".active_account"), "alice\n").unwrap();
        fs::write(
            env.accounts_root.join(".lock"),
            format!(
                r#"{{
                  "pid": {},
                  "account": "alice",
                  "command": "cdx",
                  "started_at": "2026-04-25T00:00:00Z"
                }}"#,
                std::process::id()
            ),
        )
        .unwrap();
        let fake_codex = env.base_home.join("fake-bin/codex");
        write_executable(
            &fake_codex,
            r#"#!/bin/sh
set -eu
if [ "${*#*app-server}" != "$*" ]; then
  while IFS= read -r line; do
    case "$line" in
      *'"method":"initialize"'*) printf '%s\n' '{"id":1,"result":{}}' ;;
      *'"method":"account/read"'*) printf '%s\n' '{"id":2,"result":{"account":{"type":"chatgpt","email":"alice@example.com","planType":"team"}}}' ;;
      *'"method":"account/rateLimits/read"'*) printf '%s\n' '{"id":3,"result":{"rateLimitsByLimitId":{"codex":{"limitId":"codex","planType":"team","primary":{"usedPercent":1,"windowDurationMins":300,"resetsAt":1775167629},"secondary":{"usedPercent":2,"windowDurationMins":10080,"resetsAt":1775500000}}}}}' ;;
    esac
  done
  exit 0
fi
exit 1
"#,
        );
        let previous = std::env::var_os("REAL_CODEX_BIN");
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
        }
        let code = run_active_usage(&env, true).unwrap();
        match previous {
            Some(value) => unsafe { std::env::set_var("REAL_CODEX_BIN", value) },
            None => unsafe { std::env::remove_var("REAL_CODEX_BIN") },
        }

        assert_eq!(code, 0);
        let cache = fs::read_to_string(env.accounts_root.join("alice/.codex-usage.json")).unwrap();
        assert!(cache.contains(r#""stale": false"#) || !cache.contains(r#""stale""#));
        assert!(cache.contains(r#""remaining_percent": 99.0"#));
        assert!(cache.contains("alice@example.com"));
    }

    #[test]
    #[cfg(unix)]
    fn all_usage_uses_isolated_auth_home_without_shared_lock_or_activation() {
        let _guard = crate::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let env = test_env("all-isolated");
        let account_auth = env.accounts_root.join("alice/.codex/auth.json");
        fs::create_dir_all(account_auth.parent().unwrap()).unwrap();
        fs::write(
            &account_auth,
            "{\"agent_identity\":{\"account_id\":\"acct-alice\"},\"tokens\":{\"refresh_token\":\"account-token\"}}\n",
        )
        .unwrap();
        fs::write(
            env.accounts_root.join("alice/.codex-account.json"),
            r#"{"label":"alice","email":"alice@example.com","lane_key":"team","auth_source":"fresh_login"}"#,
        )
        .unwrap();
        fs::create_dir_all(&env.shared_codex_dir).unwrap();
        fs::write(&env.shared_auth_file, "shared-auth-should-not-change\n").unwrap();
        fs::write(env.accounts_root.join(".active_account"), "alice\n").unwrap();
        fs::write(
            env.accounts_root.join(".lock"),
            format!(
                r#"{{
                  "pid": {},
                  "account": "login",
                  "command": "cdxlogin",
                  "started_at": "2026-05-05T00:00:00Z"
                }}"#,
                std::process::id()
            ),
        )
        .unwrap();
        let seen_home = env.base_home.join("seen-home");
        let fake_codex = env.base_home.join("fake-bin/codex");
        write_executable(
            &fake_codex,
            &format!(
                r#"#!/bin/sh
set -eu
printf '%s\n' "$CODEX_HOME" >> {}
if [ ! -f "$CODEX_HOME/auth.json" ]; then
  echo missing-isolated-auth >&2
  exit 2
fi
if [ "${{CODEX_HOME}}" = "{}" ]; then
  echo touched-shared-home >&2
  exit 3
fi
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) printf '%s\n' '{{"id":1,"result":{{}}}}' ;;
    *'"method":"account/read"'*) printf '%s\n' '{{"id":2,"result":{{"account":{{"type":"chatgpt","email":"alice@example.com","planType":"team"}}}}}}' ;;
    *'"method":"account/rateLimits/read"'*) printf '%s\n' '{{"id":3,"result":{{"rateLimitsByLimitId":{{"codex":{{"limitId":"codex","planType":"team","primary":{{"usedPercent":5,"windowDurationMins":300,"resetsAt":1775167629}},"secondary":{{"usedPercent":10,"windowDurationMins":10080,"resetsAt":1775500000}}}}}}}}}}' ;;
  esac
done
"#,
                seen_home.display(),
                env.shared_codex_dir.display()
            ),
        );
        let previous = std::env::var_os("REAL_CODEX_BIN");
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
        }
        let report = probe_all_usage_live(&env).unwrap();
        match previous {
            Some(value) => unsafe { std::env::set_var("REAL_CODEX_BIN", value) },
            None => unsafe { std::env::remove_var("REAL_CODEX_BIN") },
        }

        assert_eq!(report.rows.len(), 1);
        assert_eq!(report.rows[0].account, "alice");
        assert_eq!(report.rows[0].five_hour_left.as_deref(), Some("95%"));
        assert_eq!(
            fs::read_to_string(&env.shared_auth_file).unwrap(),
            "shared-auth-should-not-change\n"
        );
        assert!(env.accounts_root.join(".lock").exists());
        let seen = fs::read_to_string(seen_home).unwrap();
        assert!(seen.contains(".codex-cli/tmp/cdx-usage-"));
        let leftover_usage_homes = fs::read_dir(env.shared_codex_dir.join("tmp"))
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("cdx-usage-")
            })
            .count();
        assert_eq!(leftover_usage_homes, 0);
    }

    #[test]
    #[cfg(unix)]
    fn all_usage_rows_reflect_quarantine_created_during_refresh() {
        let _guard = crate::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let env = test_env("all-refresh-quarantine");
        for account in ["expired-a", "expired-b"] {
            let account_auth = env.accounts_root.join(account).join(".codex/auth.json");
            fs::create_dir_all(account_auth.parent().unwrap()).unwrap();
            fs::write(
                &account_auth,
                format!(
                    "{{\"agent_identity\":{{\"account_id\":\"acct-{account}\"}},\"tokens\":{{\"refresh_token\":\"token\"}}}}\n"
                ),
            )
            .unwrap();
            fs::write(
                env.accounts_root.join(account).join(".codex-account.json"),
                format!(
                    r#"{{"label":"{account}","email":"{account}@example.com","lane_key":"team","auth_source":"fresh_login"}}"#
                ),
            )
            .unwrap();
        }
        fs::create_dir_all(&env.shared_codex_dir).unwrap();
        let fake_codex = env.base_home.join("fake-bin/codex");
        write_executable(
            &fake_codex,
            r#"#!/bin/sh
set -eu
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) printf '%s\n' '{"id":1,"result":{}}' ;;
    *'"method":"account/read"'*) printf '%s\n' '{"id":2,"result":{"account":{"type":"chatgpt","email":"expired@example.com","planType":"team"}}}' ;;
    *'"method":"account/rateLimits/read"'*) printf '%s\n' '{"id":3,"error":{"message":"GET https://chatgpt.com/backend-api/wham/usage failed: 401 Unauthorized; code: token_expired"}}' ;;
  esac
done
"#,
        );
        let previous = std::env::var_os("REAL_CODEX_BIN");
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
        }
        let report = probe_all_usage_live(&env).unwrap();
        match previous {
            Some(value) => unsafe { std::env::set_var("REAL_CODEX_BIN", value) },
            None => unsafe { std::env::remove_var("REAL_CODEX_BIN") },
        }

        assert_eq!(report.rows.len(), 2);
        assert!(
            report
                .rows
                .iter()
                .all(|row| row.state == "quarantined:auth_expired"),
            "{:?}",
            report.rows
        );
        for account in ["expired-a", "expired-b"] {
            let metadata =
                fs::read_to_string(env.accounts_root.join(account).join(".codex-account.json"))
                    .unwrap();
            let metadata: serde_json::Value = serde_json::from_str(&metadata).unwrap();
            assert_eq!(
                metadata
                    .get("quarantine_reason")
                    .and_then(serde_json::Value::as_str),
                Some("auth_expired")
            );
        }
    }
}
