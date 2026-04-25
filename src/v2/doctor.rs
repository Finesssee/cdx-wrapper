use std::fs;

use anyhow::Result;
use serde::Serialize;

use super::{
    Env,
    accounts::discover_all,
    launch::{active_lock_metadata, friendly_auth_probe_error},
    usage::{UsageCacheIdentityStatus, cached_snapshot_identity_status, probe_active_usage_live},
};

#[derive(Debug, Serialize)]
struct DoctorReport {
    ok: bool,
    active_account: Option<String>,
    account_count: usize,
    quarantined_account_count: usize,
    shared_auth_exists: bool,
    active_account_auth_exists: bool,
    shared_auth_matches_active_account: Option<bool>,
    lock: LockReport,
    usage_cache: UsageCacheReport,
    token: TokenReport,
    warnings: Vec<String>,
    failures: Vec<String>,
}

#[derive(Debug, Serialize)]
struct LockReport {
    active: bool,
    account: Option<String>,
    command: Option<String>,
    pid: Option<u32>,
}

#[derive(Debug, Serialize)]
struct UsageCacheReport {
    status: String,
    email: Option<String>,
    captured_at: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct TokenReport {
    valid: bool,
    email: Option<String>,
    source: Option<String>,
    error: Option<String>,
}

pub fn run_doctor(env: &Env, json: bool) -> Result<i32> {
    let report = build_report(env);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_report(&report);
    }
    Ok(if report.failures.is_empty() { 0 } else { 1 })
}

fn build_report(env: &Env) -> DoctorReport {
    let mut warnings = Vec::new();
    let mut failures = Vec::new();
    let accounts = discover_all(env).unwrap_or_else(|err| {
        failures.push(format!("failed to discover accounts: {err}"));
        Vec::new()
    });
    let active_account = active_account(env);
    let quarantined_account_count = accounts
        .iter()
        .filter(|account| !account.metadata.quarantine_reason.trim().is_empty())
        .count();
    if quarantined_account_count > 0 {
        warnings.push(format!(
            "{quarantined_account_count} account(s) are quarantined; run `cdx list --all`"
        ));
    }
    let active = active_account
        .as_deref()
        .and_then(|key| accounts.iter().find(|account| account.key == key));

    if active_account.is_none() {
        warnings.push("no active account marker recorded".to_string());
    } else if active.is_none() {
        failures.push(format!(
            "active account {} is not a saved usable account",
            active_account.as_deref().unwrap_or_default()
        ));
    }

    let shared_auth_exists = env.shared_auth_file.exists();
    if !shared_auth_exists {
        failures.push(format!(
            "shared auth missing: {}",
            env.shared_auth_file.display()
        ));
    }

    let active_account_auth_exists = active
        .map(|account| account.auth_file.exists())
        .unwrap_or(false);
    if active_account.is_some() && !active_account_auth_exists {
        failures.push("active account auth file is missing".to_string());
    }

    let shared_auth_matches_active_account = active.map(|account| {
        fs::read(&env.shared_auth_file)
            .ok()
            .zip(fs::read(&account.auth_file).ok())
            .is_some_and(|(shared, account)| shared == account)
    });
    if shared_auth_matches_active_account == Some(false) {
        failures.push("shared auth does not match active account auth".to_string());
    }

    let lock = active_lock_metadata(env)
        .map(|metadata| LockReport {
            active: true,
            account: metadata.account,
            command: metadata.command,
            pid: metadata.pid,
        })
        .unwrap_or(LockReport {
            active: false,
            account: None,
            command: None,
            pid: None,
        });

    let usage_cache = match active_account.as_deref() {
        Some(account) => match cached_snapshot_identity_status(env, account) {
            UsageCacheIdentityStatus::Missing => UsageCacheReport {
                status: "missing".to_string(),
                email: None,
                captured_at: None,
                error: None,
            },
            UsageCacheIdentityStatus::Matches { email, captured_at } => UsageCacheReport {
                status: "matches".to_string(),
                email,
                captured_at: Some(captured_at),
                error: None,
            },
            UsageCacheIdentityStatus::Mismatch(error) => {
                failures.push(error.clone());
                UsageCacheReport {
                    status: "mismatch".to_string(),
                    email: None,
                    captured_at: None,
                    error: Some(error),
                }
            }
        },
        None => UsageCacheReport {
            status: "unknown".to_string(),
            email: None,
            captured_at: None,
            error: Some("no active account".to_string()),
        },
    };

    let token = match active {
        Some(_) if lock.active => TokenReport {
            valid: false,
            email: None,
            source: None,
            error: Some("skipped while cdx-managed lock is active".to_string()),
        },
        Some(_) => match probe_active_usage_live(env) {
            Ok(snapshot) if snapshot.error.is_none() => TokenReport {
                valid: true,
                email: snapshot
                    .account_identity
                    .as_ref()
                    .and_then(|identity| identity.email.clone()),
                source: Some(snapshot.source),
                error: None,
            },
            Ok(snapshot) => {
                let error = snapshot
                    .error
                    .unwrap_or_else(|| "usage probe failed".to_string());
                let error = active_account
                    .as_deref()
                    .map(|account| friendly_auth_probe_error(account, &error))
                    .unwrap_or(error);
                failures.push(format!("token check failed: {error}"));
                TokenReport {
                    valid: false,
                    email: None,
                    source: Some(snapshot.source),
                    error: Some(error),
                }
            }
            Err(err) => {
                let raw_error = err.to_string();
                let error = active_account
                    .as_deref()
                    .map(|account| friendly_auth_probe_error(account, &raw_error))
                    .unwrap_or(raw_error);
                if error.contains("cdx-managed") || error.contains(".lock") {
                    warnings.push(format!("token check skipped: {error}"));
                } else {
                    failures.push(format!("token check failed: {error}"));
                }
                TokenReport {
                    valid: false,
                    email: None,
                    source: None,
                    error: Some(error),
                }
            }
        },
        None => TokenReport {
            valid: false,
            email: None,
            source: None,
            error: Some("no active account".to_string()),
        },
    };

    DoctorReport {
        ok: failures.is_empty(),
        active_account,
        account_count: accounts.len(),
        quarantined_account_count,
        shared_auth_exists,
        active_account_auth_exists,
        shared_auth_matches_active_account,
        lock,
        usage_cache,
        token,
        warnings,
        failures,
    }
}

fn print_report(report: &DoctorReport) {
    print_line(
        report.active_account.is_some(),
        "active-account",
        report.active_account.as_deref().unwrap_or("none"),
    );
    print_line(
        report.account_count > 0,
        "saved-accounts",
        &report.account_count.to_string(),
    );
    if report.quarantined_account_count > 0 {
        println!(
            "WARN  quarantined-accounts: {}",
            report.quarantined_account_count
        );
    }
    print_line(
        report.shared_auth_exists,
        "shared-auth",
        if report.shared_auth_exists {
            "present"
        } else {
            "missing"
        },
    );
    print_line(
        report.active_account_auth_exists,
        "active-auth",
        if report.active_account_auth_exists {
            "present"
        } else {
            "missing"
        },
    );
    match report.shared_auth_matches_active_account {
        Some(value) => print_line(
            value,
            "shared-auth-match",
            if value {
                "matches active account"
            } else {
                "mismatch"
            },
        ),
        None => println!("WARN  shared-auth-match: unavailable"),
    }
    if report.lock.active {
        println!(
            "WARN  lock: active account={} command={} pid={}",
            report.lock.account.as_deref().unwrap_or("unknown"),
            report.lock.command.as_deref().unwrap_or("unknown"),
            report
                .lock
                .pid
                .map(|pid| pid.to_string())
                .unwrap_or_else(|| "unknown".to_string())
        );
    } else {
        println!("OK    lock: none");
    }
    match report.usage_cache.status.as_str() {
        "matches" => println!(
            "OK    usage-cache: matches{}",
            report
                .usage_cache
                .email
                .as_ref()
                .map(|email| format!(" ({email})"))
                .unwrap_or_default()
        ),
        "missing" => println!("WARN  usage-cache: missing"),
        "mismatch" => println!(
            "FAIL  usage-cache: {}",
            report.usage_cache.error.as_deref().unwrap_or("mismatch")
        ),
        _ => println!("WARN  usage-cache: unavailable"),
    }
    print_line(
        report.token.valid,
        "token",
        report
            .token
            .email
            .as_deref()
            .or(report.token.error.as_deref())
            .unwrap_or("unknown"),
    );
    for warning in &report.warnings {
        println!("WARN  {warning}");
    }
    for failure in &report.failures {
        println!("FAIL  {failure}");
    }
    if report.failures.is_empty() {
        println!("OK    doctor: shared-auth checks passed");
    } else {
        println!("FAIL  doctor: {} failure(s)", report.failures.len());
    }
}

fn print_line(ok: bool, label: &str, detail: &str) {
    println!("{}  {label}: {detail}", if ok { "OK  " } else { "FAIL" });
}

fn active_account(env: &Env) -> Option<String> {
    fs::read_to_string(env.accounts_root.join(".active_account"))
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}
