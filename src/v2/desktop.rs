use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use serde::Serialize;
use uuid::Uuid;

use super::{
    Env,
    usage::{
        UsageAccountIdentity, UsageRateLimit, local_reset_time, report_plan_type,
        run_app_server_usage_for_home_with_codex,
    },
};
use crate::ensure_owner_only_file;

const DESKTOP_APP: &str = "/Applications/Codex.app";
const DESKTOP_BUNDLED_CODEX: &str = "/Applications/Codex.app/Contents/Resources/codex";

#[derive(Debug, Serialize)]
pub struct DesktopStatus {
    pub desktop_app_installed: bool,
    pub desktop_app_running: bool,
    pub desktop_app_pids: Vec<u32>,
    pub desktop_app_server_running: bool,
    pub desktop_app_server_pids: Vec<u32>,
    pub desktop_home: String,
    pub desktop_auth_exists: bool,
    pub desktop_control_socket_exists: bool,
    pub bundled_codex: Option<String>,
    pub live_proxy_available: bool,
    pub note: String,
}

#[derive(Debug, Serialize)]
pub struct DesktopUsageSnapshot {
    pub schema_version: u32,
    pub source: String,
    pub captured_at: String,
    pub desktop_home: String,
    pub account_identity: Option<UsageAccountIdentity>,
    pub plan: Option<String>,
    pub rate_limits: Vec<UsageRateLimit>,
    pub five_hour_left: Option<String>,
    pub five_hour_reset_local: Option<String>,
    pub seven_day_left: Option<String>,
    pub seven_day_reset_local: Option<String>,
}

pub fn run_app(args: &[String]) -> Result<i32> {
    let options = parse_app_args(args)?;
    let env = Env::load();
    match options.command {
        AppCommand::Status => run_status(&env, options.json),
        AppCommand::Usage | AppCommand::Active => run_usage(&env, options.json),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppCommand {
    Status,
    Usage,
    Active,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AppOptions {
    command: AppCommand,
    json: bool,
}

fn parse_app_args(args: &[String]) -> Result<AppOptions> {
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "-h" | "--help" | "help"))
    {
        print_app_help();
        std::process::exit(0);
    }

    let mut command = AppCommand::Status;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "status" => command = AppCommand::Status,
            "usage" => command = AppCommand::Usage,
            "active" => command = AppCommand::Active,
            value => bail!(
                "unknown argument: {value}\n  example: cdx app status\n  help: cdx app --help"
            ),
        }
    }
    Ok(AppOptions { command, json })
}

fn print_app_help() {
    println!(
        "\
cdx app - inspect Codex.app without touching Desktop auth

Usage:
  cdx app status [--json]
  cdx app usage [--json]
  cdx app active [--json]

Notes:
  cdx app reads Desktop auth from ~/.codex/auth.json by copying it to a temp home.
  It never swaps or overwrites Codex.app auth, so the Desktop app does not need a restart."
    );
}

fn run_status(env: &Env, json: bool) -> Result<i32> {
    let status = desktop_status(env)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&status)?);
    } else {
        print_desktop_status(&status);
    }
    Ok(0)
}

fn run_usage(env: &Env, json: bool) -> Result<i32> {
    let snapshot = desktop_usage(env)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&snapshot)?);
    } else {
        print_desktop_usage(&snapshot);
    }
    Ok(0)
}

fn desktop_status(env: &Env) -> Result<DesktopStatus> {
    let desktop_home = desktop_home(env);
    let auth = desktop_home.join("auth.json");
    let socket = desktop_control_socket(&desktop_home);
    let desktop_pids = matching_pids("/Applications/Codex.app/Contents/MacOS/Codex")?;
    let server_pids = matching_pids("/Applications/Codex.app/Contents/Resources/codex app-server")?;
    let bundled_codex = bundled_codex().filter(|path| path.exists());
    let live_proxy_available = socket.exists();
    let note = if live_proxy_available {
        "Desktop control socket is present; proxy attach may be possible.".to_string()
    } else if !server_pids.is_empty() {
        "Desktop app-server is running in stdio mode; cdx uses a temp auth snapshot instead."
            .to_string()
    } else {
        "Desktop app-server is not running; cdx can still inspect saved Desktop auth.".to_string()
    };
    Ok(DesktopStatus {
        desktop_app_installed: Path::new(DESKTOP_APP).exists(),
        desktop_app_running: !desktop_pids.is_empty(),
        desktop_app_pids: desktop_pids,
        desktop_app_server_running: !server_pids.is_empty(),
        desktop_app_server_pids: server_pids,
        desktop_home: desktop_home.display().to_string(),
        desktop_auth_exists: auth.exists(),
        desktop_control_socket_exists: socket.exists(),
        bundled_codex: bundled_codex.map(|path| path.display().to_string()),
        live_proxy_available,
        note,
    })
}

fn desktop_usage(env: &Env) -> Result<DesktopUsageSnapshot> {
    let desktop_home = desktop_home(env);
    let auth = desktop_home.join("auth.json");
    if !auth.exists() {
        bail!(
            "Codex.app auth not found at {}; open Codex.app and sign in first",
            auth.display()
        );
    }
    let codex = bundled_codex()
        .filter(|path| path.exists())
        .ok_or_else(|| anyhow!("Codex.app bundled codex binary not found"))?;
    let temp_home = create_temp_desktop_probe_home(env)?;
    let result = (|| {
        let temp_auth = temp_home.join("auth.json");
        fs::copy(&auth, &temp_auth)
            .with_context(|| format!("failed to copy {}", auth.display()))?;
        ensure_owner_only_file(&temp_auth)?;
        let report = run_app_server_usage_for_home_with_codex(&temp_home, &codex)?;
        let codex_limit = report.rate_limits.iter().find(|limit| {
            limit
                .limit_id
                .as_deref()
                .is_some_and(|value| value.eq_ignore_ascii_case("codex"))
        });
        let primary = codex_limit.and_then(|limit| limit.primary.as_ref());
        let secondary = codex_limit.and_then(|limit| limit.secondary.as_ref());
        Ok(DesktopUsageSnapshot {
            schema_version: 1,
            source: "desktop_auth_snapshot_app_server_rpc".to_string(),
            captured_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            desktop_home: desktop_home.display().to_string(),
            account_identity: report.account_identity.clone(),
            plan: report_plan_type(&report),
            five_hour_left: primary.and_then(|window| window.remaining_percent.map(format_percent)),
            five_hour_reset_local: primary.and_then(local_reset_time),
            seven_day_left: secondary
                .and_then(|window| window.remaining_percent.map(format_percent)),
            seven_day_reset_local: secondary.and_then(local_reset_time),
            rate_limits: report.rate_limits,
        })
    })();
    let cleanup = fs::remove_dir_all(&temp_home);
    match (result, cleanup) {
        (Ok(snapshot), Ok(())) => Ok(snapshot),
        (Ok(snapshot), Err(err)) => {
            eprintln!(
                "cdx app: warning: temp probe home was left at {}: {err}",
                temp_home.display()
            );
            Ok(snapshot)
        }
        (Err(err), _) => Err(err),
    }
}

fn print_desktop_status(status: &DesktopStatus) {
    println!(
        "Codex.app: {}",
        if status.desktop_app_running {
            format!("running {:?}", status.desktop_app_pids)
        } else if status.desktop_app_installed {
            "installed, not running".to_string()
        } else {
            "not installed".to_string()
        }
    );
    println!(
        "app-server: {}",
        if status.desktop_app_server_running {
            format!("running {:?}", status.desktop_app_server_pids)
        } else {
            "not running".to_string()
        }
    );
    println!("desktop home: {}", status.desktop_home);
    println!(
        "auth: {}",
        if status.desktop_auth_exists {
            "present"
        } else {
            "missing"
        }
    );
    println!(
        "control socket: {}",
        if status.desktop_control_socket_exists {
            "present"
        } else {
            "missing"
        }
    );
    println!(
        "bundled codex: {}",
        status.bundled_codex.as_deref().unwrap_or("missing")
    );
    println!("note: {}", status.note);
}

fn print_desktop_usage(snapshot: &DesktopUsageSnapshot) {
    if let Some(identity) = &snapshot.account_identity {
        if let Some(email) = &identity.email {
            println!("Account: {email}");
        }
    }
    if let Some(plan) = &snapshot.plan {
        println!("Plan: {plan}");
    }
    println!(
        "5h: {} reset {}",
        snapshot.five_hour_left.as_deref().unwrap_or("?"),
        snapshot.five_hour_reset_local.as_deref().unwrap_or("?")
    );
    println!(
        "7d: {} reset {}",
        snapshot.seven_day_left.as_deref().unwrap_or("?"),
        snapshot.seven_day_reset_local.as_deref().unwrap_or("?")
    );
    println!("source: {}", snapshot.source);
}

fn desktop_home(env: &Env) -> PathBuf {
    env.base_home.join(".codex")
}

fn desktop_control_socket(desktop_home: &Path) -> PathBuf {
    desktop_home
        .join("app-server-control")
        .join("app-server-control.sock")
}

fn bundled_codex() -> Option<PathBuf> {
    Some(PathBuf::from(DESKTOP_BUNDLED_CODEX))
}

fn create_temp_desktop_probe_home(env: &Env) -> Result<PathBuf> {
    let dir = env
        .shared_codex_dir
        .join("tmp")
        .join(format!("cdx-desktop-probe-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

fn matching_pids(needle: &str) -> Result<Vec<u32>> {
    let output = Command::new("ps")
        .args(["-axo", "pid=,command="])
        .output()
        .context("failed to inspect running processes")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let current_pid = std::process::id();
    let mut pids = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim_start();
        let Some((pid_text, command)) = trimmed.split_once(' ') else {
            continue;
        };
        if !command.contains(needle) || command.contains("rg -i") {
            continue;
        }
        let Ok(pid) = pid_text.trim().parse::<u32>() else {
            continue;
        };
        if pid != current_pid {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids.dedup();
    Ok(pids)
}

fn format_percent(value: f64) -> String {
    if value.fract().abs() < f64::EPSILON {
        format!("{}%", value as i64)
    } else {
        format!("{value:.1}%")
    }
}
