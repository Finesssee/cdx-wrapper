use std::fs;

use anyhow::Result;
use serde::Serialize;

use super::{
    Env,
    accounts::discover_all,
    desktop::{desktop_probe_cleanup_self_test, desktop_status, desktop_usage},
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
    #[serde(skip_serializing_if = "Option::is_none")]
    deep: Option<DeepReport>,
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

#[derive(Debug, Serialize)]
struct DeepReport {
    desktop: DesktopDeepReport,
    temp_cleanup: TempCleanupReport,
}

#[derive(Debug, Serialize)]
struct DesktopDeepReport {
    supported: bool,
    installed: bool,
    running: bool,
    app_server_running: bool,
    auth_exists: bool,
    bundled_codex: Option<String>,
    usage: DesktopUsageDoctorReport,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct DesktopUsageDoctorReport {
    ok: bool,
    account: Option<String>,
    match_kind: Option<String>,
    email: Option<String>,
    plan: Option<String>,
    five_hour_left: Option<String>,
    five_hour_reset_local: Option<String>,
    seven_day_left: Option<String>,
    seven_day_reset_local: Option<String>,
    source: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct TempCleanupReport {
    ok: bool,
    error: Option<String>,
}

pub fn run_doctor(env: &Env, json: bool, deep: bool) -> Result<i32> {
    let report = build_report(env, deep);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_report(&report);
    }
    Ok(if report.failures.is_empty() { 0 } else { 1 })
}

fn build_report(env: &Env, deep: bool) -> DoctorReport {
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

    let deep = if deep {
        Some(build_deep_report(env, &mut warnings))
    } else {
        None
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
        deep,
        warnings,
        failures,
    }
}

fn build_deep_report(env: &Env, warnings: &mut Vec<String>) -> DeepReport {
    let desktop = build_desktop_deep_report(env, warnings);
    let temp_cleanup = match desktop_probe_cleanup_self_test(env) {
        Ok(()) => TempCleanupReport {
            ok: true,
            error: None,
        },
        Err(err) => {
            let error = err.to_string();
            warnings.push(format!("desktop temp cleanup self-test failed: {error}"));
            TempCleanupReport {
                ok: false,
                error: Some(error),
            }
        }
    };
    DeepReport {
        desktop,
        temp_cleanup,
    }
}

fn build_desktop_deep_report(env: &Env, warnings: &mut Vec<String>) -> DesktopDeepReport {
    match desktop_status(env) {
        Ok(status) => {
            if !status.desktop_app_installed {
                warnings.push("Codex Desktop app was not found".to_string());
            }
            if !status.desktop_auth_exists {
                warnings
                    .push("Codex Desktop auth is missing; open Desktop and sign in".to_string());
            }
            if status.bundled_codex.is_none() {
                warnings.push("Codex Desktop bundled codex binary was not found".to_string());
            }
            let usage = if status.desktop_auth_exists && status.bundled_codex.is_some() {
                match desktop_usage(env) {
                    Ok(snapshot) => DesktopUsageDoctorReport {
                        ok: true,
                        account: snapshot.desktop_account,
                        match_kind: Some(snapshot.desktop_account_match),
                        email: snapshot
                            .account_identity
                            .as_ref()
                            .and_then(|identity| identity.email.clone()),
                        plan: snapshot.plan,
                        five_hour_left: snapshot.five_hour_left,
                        five_hour_reset_local: snapshot.five_hour_reset_local,
                        seven_day_left: snapshot.seven_day_left,
                        seven_day_reset_local: snapshot.seven_day_reset_local,
                        source: Some(snapshot.source),
                        error: None,
                    },
                    Err(err) => {
                        let error = err.to_string();
                        warnings.push(format!("Codex Desktop usage probe failed: {error}"));
                        DesktopUsageDoctorReport {
                            ok: false,
                            account: None,
                            match_kind: None,
                            email: None,
                            plan: None,
                            five_hour_left: None,
                            five_hour_reset_local: None,
                            seven_day_left: None,
                            seven_day_reset_local: None,
                            source: None,
                            error: Some(error),
                        }
                    }
                }
            } else {
                DesktopUsageDoctorReport {
                    ok: false,
                    account: None,
                    match_kind: None,
                    email: None,
                    plan: None,
                    five_hour_left: None,
                    five_hour_reset_local: None,
                    seven_day_left: None,
                    seven_day_reset_local: None,
                    source: None,
                    error: Some("skipped; Desktop auth or bundled codex is missing".to_string()),
                }
            };
            DesktopDeepReport {
                supported: status.desktop_app_installed || status.bundled_codex.is_some(),
                installed: status.desktop_app_installed,
                running: status.desktop_app_running,
                app_server_running: status.desktop_app_server_running,
                auth_exists: status.desktop_auth_exists,
                bundled_codex: status.bundled_codex,
                usage,
                error: None,
            }
        }
        Err(err) => {
            let error = err.to_string();
            warnings.push(format!("Codex Desktop status failed: {error}"));
            DesktopDeepReport {
                supported: false,
                installed: false,
                running: false,
                app_server_running: false,
                auth_exists: false,
                bundled_codex: None,
                usage: DesktopUsageDoctorReport {
                    ok: false,
                    account: None,
                    match_kind: None,
                    email: None,
                    plan: None,
                    five_hour_left: None,
                    five_hour_reset_local: None,
                    seven_day_left: None,
                    seven_day_reset_local: None,
                    source: None,
                    error: Some("skipped; Desktop status failed".to_string()),
                },
                error: Some(error),
            }
        }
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
    if let Some(deep) = &report.deep {
        println!(
            "{}  desktop-app: {}",
            if deep.desktop.installed {
                "OK  "
            } else {
                "WARN"
            },
            if deep.desktop.installed {
                "installed"
            } else {
                "not found"
            }
        );
        println!(
            "{}  desktop-auth: {}",
            if deep.desktop.auth_exists {
                "OK  "
            } else {
                "WARN"
            },
            if deep.desktop.auth_exists {
                "present"
            } else {
                "missing"
            }
        );
        println!(
            "{}  desktop-bundled-codex: {}",
            if deep.desktop.bundled_codex.is_some() {
                "OK  "
            } else {
                "WARN"
            },
            deep.desktop.bundled_codex.as_deref().unwrap_or("missing")
        );
        if deep.desktop.usage.ok {
            println!(
                "OK    desktop-usage: account={} plan={} 5h={} reset={} 7d={} reset={}",
                deep.desktop.usage.account.as_deref().unwrap_or("unmatched"),
                deep.desktop.usage.plan.as_deref().unwrap_or("?"),
                deep.desktop.usage.five_hour_left.as_deref().unwrap_or("?"),
                deep.desktop
                    .usage
                    .five_hour_reset_local
                    .as_deref()
                    .unwrap_or("?"),
                deep.desktop.usage.seven_day_left.as_deref().unwrap_or("?"),
                deep.desktop
                    .usage
                    .seven_day_reset_local
                    .as_deref()
                    .unwrap_or("?")
            );
        } else {
            println!(
                "WARN  desktop-usage: {}",
                deep.desktop.usage.error.as_deref().unwrap_or("unavailable")
            );
        }
        println!(
            "{}  desktop-temp-cleanup: {}",
            if deep.temp_cleanup.ok { "OK  " } else { "WARN" },
            deep.temp_cleanup.error.as_deref().unwrap_or("passed")
        );
    }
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
