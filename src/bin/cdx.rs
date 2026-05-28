use std::fs;
use std::io::IsTerminal;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value;

use cdx_wrapper::atomic_write::atomic_write_bytes;
use cdx_wrapper::ensure_owner_only_file;
use cdx_wrapper::v2::{
    Env,
    accounts::{
        Account, discover, discover_all, normalize_lane_key, quarantine_account,
        update_account_plan,
    },
    desktop, doctor,
    launch::{
        activate_account, active_lock_metadata, auth_error_is_invalidated, ensure_shared_codex,
        native_codex_exists, run_selected_account_codex,
    },
    usage::{
        UsageAllReport, codex_rate_limit, local_reset_time, probe_account_usage_live,
        probe_all_usage_live, report_plan_type, run_app_server_usage_for_home,
    },
};

fn main() -> Result<()> {
    let raw_args = std::env::args().skip(1).collect::<Vec<_>>();
    if let Some(code) = run_cdx_subcommand(&raw_args)? {
        std::process::exit(code);
    }

    let env = Env::load();
    ensure_shared_codex(&env)?;
    if !native_codex_exists() {
        bail!("native codex binary not found in PATH");
    }

    let (requested_account, codex_args) = parse_args(raw_args)?;
    let accounts = discover(&env)?;
    if accounts.is_empty() {
        bail!("no usable codex accounts found");
    }
    let selected = select_account(&env, &accounts, requested_account.as_deref())?;
    let code = run_selected_account_codex(&env, selected, &codex_args)?;
    std::process::exit(code);
}

fn run_cdx_subcommand(args: &[String]) -> Result<Option<i32>> {
    if matches!(
        args.first().map(String::as_str),
        Some("-h" | "--help" | "help")
    ) {
        print_cdx_help();
        return Ok(Some(0));
    }
    let Some((binary, forwarded)) = cdx_subcommand_helper(args) else {
        return Ok(None);
    };
    if binary == "cdx-removed-account-alias" {
        bail!(
            "`cdx account ...` has been removed; use `cdx list`, `cdx active`, or `cdx use <account>`"
        );
    }
    if binary == "cdx-removed-legacy-subcommand" {
        let command = forwarded
            .first()
            .map(String::as_str)
            .unwrap_or("legacy command");
        bail!(
            "`cdx {command}` is not part of the supported cdx surface anymore; use `cdx list`, `cdx active`, `cdx use <account>`, `cdx explain <account>`, `cdx login`, `cdx usage`, `cdx app`, `cdx doctor`, or `cdxr`"
        );
    }
    if binary == "cdx-list" {
        let options = parse_list_args(&forwarded)?;
        let env = Env::load();
        return run_list(&env, &options).map(Some);
    }
    if binary == "cdx-active" {
        let options = parse_active_args(&forwarded)?;
        let env = Env::load();
        return run_active(&env, &options).map(Some);
    }
    if binary == "cdx-use" {
        let options = parse_use_args(&forwarded)?;
        let env = Env::load();
        return run_use(&env, &options).map(Some);
    }
    if binary == "cdx-explain" {
        let options = parse_explain_args(&forwarded)?;
        let env = Env::load();
        return run_explain(&env, &options).map(Some);
    }
    if binary == "cdx-doctor" {
        let options = parse_doctor_args(&forwarded)?;
        let env = Env::load();
        return doctor::run_doctor(&env, options.json, options.deep).map(Some);
    }
    if binary == "cdx-status" {
        let options = parse_status_args(&forwarded)?;
        let env = Env::load();
        return run_status(&env, &options).map(Some);
    }
    if binary == "cdx-config" {
        let options = parse_config_args(&forwarded)?;
        let env = Env::load();
        return run_config(&env, &options).map(Some);
    }
    if binary == "cdx-health" {
        let options = parse_health_args(&forwarded)?;
        let env = Env::load();
        return run_health(&env, &options).map(Some);
    }
    if binary == "cdx-app" {
        return cdx_wrapper::v2::desktop::run_app(&forwarded).map(Some);
    }
    let status = run_helper(binary, &forwarded)?;
    Ok(Some(exit_code(status.code())))
}

fn print_cdx_help() {
    println!(
        "\
cdx - Codex account wrapper

Usage:
  cdx [--account <account>] [--] [codex args...]
  cdx login [--bulk] [--account <account>] [--browser|--device|--manual-callback]
  cdx usage [--all] [--json]
  cdx status [--json]
  cdx config guard [--json] [--check]
  cdx health --all [--json]
  cdx list
  cdx active
  cdx use <account>
  cdx explain <account> [--json]
  cdx app status [--json]
  cdx app usage [--json]
  cdx migrate
  cdx doctor [--json] [--deep]
  cdx install [options]
  cdx uninstall [options]

Examples:
  cdx login
  cdx login --manual-callback
  cdx --account personal
  cdx --account work -- --help
  cdx usage --json
  cdx status --json
  cdx usage --all
  cdx explain personal
  cdx app usage
  cdxr --account personal <session-id-or-thread-name>

Notes:
  cdx stores wrapper CLI runtime state under ~/.codex-cli so Codex.app keeps its own ~/.codex auth.
  Before launch, cdx verifies the selected account still has a paid Codex plan.
  Use `cdx <subcommand> --help` for subcommand-specific examples.
  Use `cdx -- --help` to pass --help through to native Codex."
    );
}

fn cdx_subcommand_helper(args: &[String]) -> Option<(&'static str, Vec<String>)> {
    let first = args.first().map(String::as_str)?;
    if first == "--" || first.starts_with('-') {
        return None;
    }

    match first {
        "account" | "accounts" => Some(("cdx-removed-account-alias", args.to_vec())),
        "login" => Some(("cdxlogin", args[1..].to_vec())),
        "usage" => Some(("cdxusage", args[1..].to_vec())),
        "status" => Some(("cdx-status", args[1..].to_vec())),
        "config" => Some(("cdx-config", args[1..].to_vec())),
        "health" => Some(("cdx-health", args[1..].to_vec())),
        "app" => Some(("cdx-app", args[1..].to_vec())),
        "doctor" => Some(("cdx-doctor", args[1..].to_vec())),
        "list" => Some(("cdx-list", args[1..].to_vec())),
        "active" => Some(("cdx-active", args[1..].to_vec())),
        "use" => Some(("cdx-use", args[1..].to_vec())),
        "explain" => Some(("cdx-explain", args[1..].to_vec())),
        "migrate" | "install" | "uninstall" => Some(("codex-account", args.to_vec())),
        "resolve" | "touched" | "last" | "rename" | "panel" | "quota" | "favorite" | "clone"
        | "export" | "import" | "remove" | "logout" | "shell" | "sessions" | "smart-resume"
        | "repick-resume" | "pick" | "audit" | "cleanup" | "mcp-status" | "sync-session-names"
        | "import-cliproxy" => Some(("cdx-removed-legacy-subcommand", args.to_vec())),
        _ => None,
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ListOptions {
    json: bool,
    all: bool,
}

fn parse_list_args(args: &[String]) -> Result<ListOptions> {
    let mut options = ListOptions::default();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_list_help();
                std::process::exit(0);
            }
            "--json" => options.json = true,
            "--all" => options.all = true,
            value => {
                bail!("unknown argument: {value}\n  example: cdx list\n  help: cdx list --help")
            }
        }
    }
    Ok(options)
}

fn print_list_help() {
    println!(
        "\
cdx list - show saved cdx accounts

Usage:
  cdx list [--json] [--all]

Options:
  --json  Output machine-readable account rows
  --all   Include quarantined, free-tier, and imported saved accounts"
    );
}

fn run_list(env: &Env, options: &ListOptions) -> Result<i32> {
    let accounts = if options.all {
        discover_all(env)?
    } else {
        discover(env)?
    };
    let active = read_marker(env, ".active_account");
    let touched = read_marker(env, ".touched_account");
    let mut rows = accounts
        .iter()
        .map(|account| list_row(account, active.as_deref(), touched.as_deref()))
        .collect::<Vec<_>>();
    annotate_duplicate_contexts(&mut rows);
    if options.json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else {
        print_list_rows(&rows);
    }
    Ok(0)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ActiveOptions {
    json: bool,
}

fn parse_active_args(args: &[String]) -> Result<ActiveOptions> {
    let mut options = ActiveOptions::default();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_active_help();
                std::process::exit(0);
            }
            "--json" => options.json = true,
            value => {
                bail!("unknown argument: {value}\n  example: cdx active\n  help: cdx active --help")
            }
        }
    }
    Ok(options)
}

fn print_active_help() {
    println!(
        "\
cdx active - show the active cdx account

Usage:
  cdx active [--json]

Options:
  --json  Output the active account row as JSON"
    );
}

fn run_active(env: &Env, options: &ActiveOptions) -> Result<i32> {
    let active = read_marker(env, ".active_account").ok_or_else(|| {
        anyhow::anyhow!(
            "no active cdx account recorded\n  run: cdx list\n  then: cdx use <account>"
        )
    })?;
    if options.json {
        let accounts = discover_all(env)?;
        let touched = read_marker(env, ".touched_account");
        if let Some(account) = find_account(&accounts, &active) {
            println!(
                "{}",
                serde_json::to_string_pretty(&list_row(
                    account,
                    Some(active.as_str()),
                    touched.as_deref()
                ))?
            );
        } else {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "account": active,
                    "state": "missing"
                }))?
            );
        }
    } else {
        println!("{active}");
    }
    Ok(0)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct StatusOptions {
    json: bool,
}

fn parse_status_args(args: &[String]) -> Result<StatusOptions> {
    let mut options = StatusOptions::default();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_status_help();
                std::process::exit(0);
            }
            "--json" => options.json = true,
            value => bail!(
                "unknown argument: {value}\n  example: cdx status --json\n  help: cdx status --help"
            ),
        }
    }
    Ok(options)
}

fn print_status_help() {
    println!(
        "\
cdx status - print one non-mutating cdx state snapshot

Usage:
  cdx status [--json]

Options:
  --json  Output machine-readable status for agents

Examples:
  cdx status
  cdx status --json
  cdx status --json | jq '.cli.active_account, .desktop.account'

Notes:
  Does not switch accounts, launch Codex, or restart Codex.app."
    );
}

#[derive(Debug, Serialize)]
struct StatusReport {
    ok: bool,
    cli: CliStatus,
    desktop: DesktopStatusBrief,
    config: ConfigStatus,
    accounts: AccountCounts,
    lock: LockStatus,
    paths: StatusPaths,
    warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
struct CliStatus {
    active_account: Option<String>,
    active_email: Option<String>,
    active_plan: Option<String>,
    active_state: Option<String>,
}

#[derive(Debug, Serialize)]
struct DesktopStatusBrief {
    account: Option<String>,
    account_match: Option<String>,
    email: Option<String>,
    plan: Option<String>,
    five_hour_left: Option<String>,
    seven_day_left: Option<String>,
    app_running: Option<bool>,
    app_server_running: Option<bool>,
    control_socket: Option<bool>,
}

#[derive(Debug, Serialize)]
struct ConfigStatus {
    file: String,
    model: Option<String>,
    model_is_fast: bool,
    service_tier: Option<String>,
    model_reasoning_effort: Option<String>,
    plan_mode_reasoning_effort: Option<String>,
    fast_mode: Option<bool>,
    fast_default_opt_out: Option<bool>,
    desktop_default_service_tier: Option<String>,
    desktop_user_changed_service_tier: Option<bool>,
}

#[derive(Debug, Serialize)]
struct AccountCounts {
    total: usize,
    usable: usize,
    quarantined_or_nonusable: usize,
}

#[derive(Debug, Serialize)]
struct LockStatus {
    active: bool,
    account: Option<String>,
    command: Option<String>,
    pid: Option<u32>,
}

#[derive(Debug, Serialize)]
struct StatusPaths {
    accounts_root: String,
    cli_home: String,
    desktop_home: String,
}

fn run_status(env: &Env, options: &StatusOptions) -> Result<i32> {
    let report = build_status_report(env);
    if options.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_status_report(&report);
    }
    Ok(if report.ok { 0 } else { 1 })
}

fn build_status_report(env: &Env) -> StatusReport {
    let mut warnings = Vec::new();
    let config = load_config_status(env);
    if config.service_tier.as_deref() == Some("fast") {
        warnings.push(
            "Codex config uses service_tier=\"fast\"; cdx/cdxr override launches to flex, but Codex.app may need config cleanup"
                .to_string(),
        );
    }
    if config.model_is_fast {
        warnings.push(
            "Codex config model ends with -fast; cdx/cdxr override launches to gpt-5.5, but Codex.app may need config/restart"
                .to_string(),
        );
    }
    if config.fast_mode == Some(true) {
        warnings.push(
            "Codex config has features.fast_mode=true; cdx/cdxr override launches to false, but Codex.app may need config/restart"
                .to_string(),
        );
    }
    if config.desktop_default_service_tier.as_deref() == Some("fast") {
        warnings.push(
            "Codex.app persisted default-service-tier is fast; run `cdx config guard` and restart Codex.app"
                .to_string(),
        );
    }
    let all_accounts = discover_all(env).unwrap_or_else(|err| {
        warnings.push(format!("account discovery failed: {err}"));
        Vec::new()
    });
    let usable_accounts = discover(env).unwrap_or_else(|err| {
        warnings.push(format!("usable account discovery failed: {err}"));
        Vec::new()
    });
    let active = read_marker(env, ".active_account");
    let active_row = active
        .as_deref()
        .and_then(|key| all_accounts.iter().find(|account| account.key == key))
        .map(|account| {
            list_row(
                account,
                active.as_deref(),
                read_marker(env, ".touched_account").as_deref(),
            )
        });

    let lock = active_lock_metadata(env)
        .map(|metadata| LockStatus {
            active: true,
            account: metadata.account,
            command: metadata.command,
            pid: metadata.pid,
        })
        .unwrap_or(LockStatus {
            active: false,
            account: None,
            command: None,
            pid: None,
        });

    let desktop_runtime = desktop::desktop_status(env).ok();
    let desktop_usage = match desktop::desktop_usage(env) {
        Ok(usage) => Some(usage),
        Err(err) => {
            warnings.push(format!("desktop usage unavailable: {err}"));
            None
        }
    };

    let quarantined_or_nonusable = all_accounts.len().saturating_sub(usable_accounts.len());
    StatusReport {
        ok: warnings.is_empty(),
        cli: CliStatus {
            active_account: active,
            active_email: active_row.as_ref().map(|row| row.email.clone()),
            active_plan: active_row.as_ref().map(|row| row.plan.clone()),
            active_state: active_row.as_ref().map(|row| row.state.clone()),
        },
        desktop: DesktopStatusBrief {
            account: desktop_usage
                .as_ref()
                .and_then(|usage| usage.desktop_account.clone()),
            account_match: desktop_usage
                .as_ref()
                .map(|usage| usage.desktop_account_match.clone()),
            email: desktop_usage
                .as_ref()
                .and_then(|usage| usage.account_identity.as_ref())
                .and_then(|identity| identity.email.clone()),
            plan: desktop_usage.as_ref().and_then(|usage| usage.plan.clone()),
            five_hour_left: desktop_usage
                .as_ref()
                .and_then(|usage| usage.five_hour_left.clone()),
            seven_day_left: desktop_usage
                .as_ref()
                .and_then(|usage| usage.seven_day_left.clone()),
            app_running: desktop_runtime
                .as_ref()
                .map(|status| status.desktop_app_running),
            app_server_running: desktop_runtime
                .as_ref()
                .map(|status| status.desktop_app_server_running),
            control_socket: desktop_runtime
                .as_ref()
                .map(|status| status.desktop_control_socket_exists),
        },
        config,
        accounts: AccountCounts {
            total: all_accounts.len(),
            usable: usable_accounts.len(),
            quarantined_or_nonusable,
        },
        lock,
        paths: StatusPaths {
            accounts_root: env.accounts_root.display().to_string(),
            cli_home: env.shared_codex_dir.display().to_string(),
            desktop_home: env.base_home.join(".codex").display().to_string(),
        },
        warnings,
    }
}

fn print_status_report(report: &StatusReport) {
    println!(
        "CLI: {}",
        report.cli.active_account.as_deref().unwrap_or("unknown")
    );
    println!(
        "Desktop: {}",
        report
            .desktop
            .account
            .as_deref()
            .or(report.desktop.email.as_deref())
            .unwrap_or("unknown")
    );
    println!(
        "Accounts: {} usable / {} total ({} nonusable)",
        report.accounts.usable, report.accounts.total, report.accounts.quarantined_or_nonusable
    );
    println!(
        "Usage: 5h {} / 7d {}",
        report.desktop.five_hour_left.as_deref().unwrap_or("?"),
        report.desktop.seven_day_left.as_deref().unwrap_or("?")
    );
    println!(
        "Config: model {} / tier {} / fast_mode {}",
        report.config.model.as_deref().unwrap_or("?"),
        report.config.service_tier.as_deref().unwrap_or("?"),
        report
            .config
            .fast_mode
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string())
    );
    println!(
        "Lock: {}",
        if report.lock.active {
            format!(
                "{} pid {}",
                report.lock.command.as_deref().unwrap_or("unknown"),
                report
                    .lock
                    .pid
                    .map(|pid| pid.to_string())
                    .unwrap_or_else(|| "?".to_string())
            )
        } else {
            "free".to_string()
        }
    );
    for warning in &report.warnings {
        println!("WARN: {warning}");
    }
}

fn load_config_status(env: &Env) -> ConfigStatus {
    let config_file = codex_config_file(env);
    let parsed = fs::read_to_string(&config_file)
        .ok()
        .and_then(|contents| contents.parse::<toml::Value>().ok());
    ConfigStatus {
        file: config_file.display().to_string(),
        model: parsed
            .as_ref()
            .and_then(|value| toml_string(value, &["model"])),
        model_is_fast: parsed
            .as_ref()
            .and_then(|value| toml_string(value, &["model"]))
            .as_deref()
            .is_some_and(is_fast_model_value),
        service_tier: parsed
            .as_ref()
            .and_then(|value| toml_string(value, &["service_tier"])),
        model_reasoning_effort: parsed
            .as_ref()
            .and_then(|value| toml_string(value, &["model_reasoning_effort"])),
        plan_mode_reasoning_effort: parsed
            .as_ref()
            .and_then(|value| toml_string(value, &["plan_mode_reasoning_effort"])),
        fast_mode: parsed
            .as_ref()
            .and_then(|value| toml_bool(value, &["features", "fast_mode"])),
        fast_default_opt_out: parsed
            .as_ref()
            .and_then(|value| toml_bool(value, &["notice", "fast_default_opt_out"])),
        desktop_default_service_tier: desktop_fast_state(env)
            .and_then(|state| state.default_service_tier),
        desktop_user_changed_service_tier: desktop_fast_state(env)
            .and_then(|state| state.user_changed_service_tier),
    }
}

fn is_fast_model_value(value: &str) -> bool {
    value
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .ends_with("-fast")
}

fn codex_config_file(env: &Env) -> PathBuf {
    let cli_config = env.shared_codex_dir.join("config.toml");
    if let Ok(target) = fs::read_link(&cli_config) {
        return if target.is_absolute() {
            target
        } else {
            cli_config
                .parent()
                .map(|parent| parent.join(&target))
                .unwrap_or(target)
        };
    }
    cli_config
}

fn toml_string(value: &toml::Value, path: &[&str]) -> Option<String> {
    let mut current = value;
    for segment in path {
        current = current.get(*segment)?;
    }
    current.as_str().map(str::to_string)
}

fn toml_bool(value: &toml::Value, path: &[&str]) -> Option<bool> {
    let mut current = value;
    for segment in path {
        current = current.get(*segment)?;
    }
    current.as_bool()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ConfigOptions {
    json: bool,
    check: bool,
}

#[derive(Debug, Serialize)]
struct ConfigGuardReport {
    ok: bool,
    checked_file: String,
    changed: bool,
    check_only: bool,
    changes: Vec<String>,
    config: ConfigStatus,
}

fn parse_config_args(args: &[String]) -> Result<ConfigOptions> {
    let mut options = ConfigOptions::default();
    let mut saw_guard = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_config_help();
                std::process::exit(0);
            }
            "guard" => saw_guard = true,
            "--json" => options.json = true,
            "--check" => options.check = true,
            value => bail!(
                "unknown argument: {value}\n  example: cdx config guard\n  help: cdx config --help"
            ),
        }
    }
    if !saw_guard {
        bail!("missing config command\n  example: cdx config guard");
    }
    Ok(options)
}

fn print_config_help() {
    println!(
        "\
cdx config - inspect or repair shared Codex config

Usage:
  cdx config guard [--json] [--check]

Options:
  --json   Output machine-readable guard report
  --check  Report required changes without writing them"
    );
}

fn run_config(env: &Env, options: &ConfigOptions) -> Result<i32> {
    let config_file = codex_config_file(env);
    let mut contents = fs::read_to_string(&config_file).unwrap_or_default();
    let mut changes = Vec::new();
    ensure_toml_assignment(&mut contents, None, "model", r#""gpt-5.5""#, &mut changes);
    ensure_toml_assignment(
        &mut contents,
        None,
        "cli_auth_credentials_store",
        r#""file""#,
        &mut changes,
    );
    remove_toml_assignment_values(
        &mut contents,
        None,
        "service_tier",
        &["fast", "flex"],
        &mut changes,
    );
    ensure_toml_assignment(
        &mut contents,
        None,
        "model_reasoning_effort",
        r#""medium""#,
        &mut changes,
    );
    ensure_toml_assignment(
        &mut contents,
        Some("features"),
        "fast_mode",
        "false",
        &mut changes,
    );
    ensure_toml_assignment(
        &mut contents,
        Some("notice"),
        "fast_default_opt_out",
        "true",
        &mut changes,
    );

    let changed = !changes.is_empty();
    if changed && !options.check {
        if let Some(parent) = config_file.parent() {
            fs::create_dir_all(parent)?;
        }
        atomic_write_bytes(&config_file, contents.as_bytes())?;
        ensure_owner_only_file(&config_file)?;
    }
    if !options.check {
        repair_cli_config_link(env, &config_file)?;
        clear_desktop_service_tier_override(env, &mut changes)?;
    } else {
        report_desktop_service_tier_override(env, &mut changes)?;
    }
    let report = ConfigGuardReport {
        ok: changes.is_empty() || !options.check,
        checked_file: config_file.display().to_string(),
        changed: !changes.is_empty(),
        check_only: options.check,
        changes,
        config: load_config_status(env),
    };
    if options.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if report.changed && options.check {
        println!("config needs changes:");
        for change in &report.changes {
            println!("  - {change}");
        }
    } else if report.changed {
        println!("config guard applied:");
        for change in &report.changes {
            println!("  - {change}");
        }
    } else {
        println!("config guard ok");
    }
    Ok(if report.changed && options.check {
        1
    } else {
        0
    })
}

#[derive(Debug)]
struct DesktopFastState {
    default_service_tier: Option<String>,
    user_changed_service_tier: Option<bool>,
}

fn desktop_global_state_file(env: &Env) -> PathBuf {
    env.base_home
        .join(".codex")
        .join(".codex-global-state.json")
}

fn desktop_fast_state(env: &Env) -> Option<DesktopFastState> {
    let path = desktop_global_state_file(env);
    let value = fs::read_to_string(path)
        .ok()
        .and_then(|contents| serde_json::from_str::<Value>(&contents).ok())?;
    let atom = value.get("electron-persisted-atom-state")?;
    Some(DesktopFastState {
        default_service_tier: atom
            .get("default-service-tier")
            .and_then(Value::as_str)
            .map(str::to_string),
        user_changed_service_tier: atom
            .get("has-user-changed-service-tier")
            .and_then(Value::as_bool),
    })
}

fn report_desktop_service_tier_override(env: &Env, changes: &mut Vec<String>) -> Result<()> {
    let path = desktop_global_state_file(env);
    if !path.exists() {
        return Ok(());
    }
    let Some(state) = desktop_fast_state(env) else {
        return Ok(());
    };
    if state.default_service_tier.is_some() {
        changes.push("remove Codex.app state default-service-tier override".to_string());
    }
    if state.user_changed_service_tier.is_some() {
        changes.push("remove Codex.app state has-user-changed-service-tier override".to_string());
    }
    Ok(())
}

fn clear_desktop_service_tier_override(env: &Env, changes: &mut Vec<String>) -> Result<()> {
    let path = desktop_global_state_file(env);
    if !path.exists() {
        return Ok(());
    }
    let contents = fs::read_to_string(&path)?;
    let mut value: Value = serde_json::from_str(&contents)?;
    let Some(object) = value.as_object_mut() else {
        return Ok(());
    };
    let atom = object
        .entry("electron-persisted-atom-state")
        .or_insert_with(|| Value::Object(Default::default()));
    let Some(atom_object) = atom.as_object_mut() else {
        return Ok(());
    };

    let mut changed = false;
    if atom_object.remove("default-service-tier").is_some() {
        changes.push("removed Codex.app state default-service-tier override".to_string());
        changed = true;
    }
    if atom_object
        .remove("has-user-changed-service-tier")
        .is_some()
    {
        changes.push("removed Codex.app state has-user-changed-service-tier override".to_string());
        changed = true;
    }
    if atom_object
        .get("has-seen-fast-mode-announcement")
        .and_then(Value::as_bool)
        != Some(true)
    {
        atom_object.insert(
            "has-seen-fast-mode-announcement".to_string(),
            Value::Bool(true),
        );
        changes.push("Codex.app state has-seen-fast-mode-announcement = true".to_string());
        changed = true;
    }
    if changed {
        atomic_write_json(&path, &value)?;
    }
    Ok(())
}

fn atomic_write_json(path: &Path, value: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    atomic_write_bytes(path, &bytes)?;
    ensure_owner_only_file(path)?;
    Ok(())
}

#[cfg(unix)]
fn repair_cli_config_link(env: &Env, config_file: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::symlink;

    let cli_config = env.shared_codex_dir.join("config.toml");
    if cli_config == config_file || fs::read_link(&cli_config).is_ok() {
        return Ok(());
    }
    if cli_config.exists() {
        return Ok(());
    }
    if let Some(parent) = cli_config.parent() {
        fs::create_dir_all(parent)?;
    }
    symlink(config_file, cli_config)?;
    Ok(())
}

#[cfg(not(unix))]
fn repair_cli_config_link(_env: &Env, _config_file: &std::path::Path) -> Result<()> {
    Ok(())
}

fn remove_toml_assignment_values(
    contents: &mut String,
    section: Option<&str>,
    key: &str,
    blocked_values: &[&str],
    changes: &mut Vec<String>,
) {
    let original = contents.clone();
    let mut in_target = section.is_none();
    let mut output = Vec::new();
    let mut removed = false;

    for line in original.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_target = section.is_some_and(|name| trimmed == format!("[{name}]"));
            output.push(line.to_string());
            continue;
        }
        if in_target && toml_line_has_blocked_value(trimmed, key, blocked_values) {
            removed = true;
            continue;
        }
        output.push(line.to_string());
    }

    if removed {
        *contents = output.join("\n");
        contents.push('\n');
        changes.push(format!("removed unsupported {key} override"));
    }
}

fn toml_line_has_blocked_value(line: &str, key: &str, blocked_values: &[&str]) -> bool {
    let Some((left, right)) = line.split_once('=') else {
        return false;
    };
    if left.trim() != key {
        return false;
    }
    let value = right
        .split('#')
        .next()
        .unwrap_or_default()
        .trim()
        .trim_matches('"')
        .trim_matches('\'');
    blocked_values.contains(&value)
}

fn ensure_toml_assignment(
    contents: &mut String,
    section: Option<&str>,
    key: &str,
    required_value: &str,
    changes: &mut Vec<String>,
) {
    let required_line = format!("{key} = {required_value}");
    if toml_assignment_matches(contents, section, key, required_value) {
        return;
    }
    *contents = upsert_toml_assignment(contents, section, key, &required_line);
    changes.push(match section {
        Some(section) => format!("{section}.{key} = {required_value}"),
        None => format!("{key} = {required_value}"),
    });
}

fn toml_assignment_matches(contents: &str, section: Option<&str>, key: &str, value: &str) -> bool {
    let mut current_section: Option<&str> = None;
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            current_section = Some(trimmed.trim_matches(&['[', ']'][..]));
            continue;
        }
        if current_section == section
            && let Some((lhs, rhs)) = trimmed.split_once('=')
            && lhs.trim() == key
        {
            return rhs.trim() == value;
        }
    }
    false
}

fn upsert_toml_assignment(contents: &str, section: Option<&str>, key: &str, line: &str) -> String {
    let mut out = Vec::new();
    let mut target_section_seen = section.is_none();
    let mut updated = false;
    for raw in contents.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if target_section_seen && !updated {
                out.push(line.to_string());
                updated = true;
            }
            let current_section = trimmed.trim_matches(&['[', ']'][..]);
            target_section_seen = Some(current_section) == section;
            out.push(raw.to_string());
            continue;
        }
        if target_section_seen
            && let Some((lhs, _)) = trimmed.split_once('=')
            && lhs.trim() == key
        {
            out.push(line.to_string());
            updated = true;
            continue;
        }
        out.push(raw.to_string());
    }
    if !updated {
        if let Some(section) = section
            && !target_section_seen
        {
            if !out.last().is_none_or(|line| line.trim().is_empty()) {
                out.push(String::new());
            }
            out.push(format!("[{section}]"));
        }
        out.push(line.to_string());
    }
    let mut joined = out.join("\n");
    joined.push('\n');
    joined
}

#[derive(Debug, Default, PartialEq, Eq)]
struct HealthOptions {
    json: bool,
    all: bool,
}

#[derive(Debug, Serialize)]
struct HealthReport {
    ok: bool,
    suggested_account: Option<String>,
    warnings: Vec<String>,
    rows: Vec<HealthRow>,
}

#[derive(Debug, Serialize)]
struct HealthRow {
    account: String,
    email: String,
    plan: String,
    state: String,
    five_hour_left: Option<String>,
    five_hour_reset_local: Option<String>,
    seven_day_left: Option<String>,
    seven_day_reset_local: Option<String>,
    usable_now: bool,
    reason: Option<String>,
}

fn parse_health_args(args: &[String]) -> Result<HealthOptions> {
    let mut options = HealthOptions::default();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_health_help();
                std::process::exit(0);
            }
            "--json" => options.json = true,
            "--all" => options.all = true,
            value => bail!(
                "unknown argument: {value}\n  example: cdx health --all\n  help: cdx health --help"
            ),
        }
    }
    Ok(options)
}

fn print_health_help() {
    println!(
        "\
cdx health - check launchable account health and usage availability

Usage:
  cdx health --all [--json]

Options:
  --all   Check every usable account
  --json  Output machine-readable health report"
    );
}

fn run_health(env: &Env, options: &HealthOptions) -> Result<i32> {
    if !options.all {
        bail!("cdx health currently requires --all\n  example: cdx health --all");
    }
    let usage = probe_all_usage_live(env)?;
    let report = health_report_from_usage(&usage);
    if options.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_health_report(&report);
    }
    Ok(if report.ok { 0 } else { 1 })
}

fn health_report_from_usage(usage: &UsageAllReport) -> HealthReport {
    let rows = usage
        .rows
        .iter()
        .map(|row| {
            let five = parse_percent(row.five_hour_left.as_deref());
            let seven = parse_percent(row.seven_day_left.as_deref());
            let reason = if let Some(error) = &row.error {
                Some(usage_error_recovery_message(&row.state, error))
            } else if row.state != "usable" {
                Some(state_recovery_message(&row.state))
            } else if five.is_some_and(|value| value <= 0.0) {
                Some(format!(
                    "5h usage exhausted; resets {}",
                    row.five_hour_reset_local.as_deref().unwrap_or("?")
                ))
            } else if seven.is_some_and(|value| value <= 0.0) {
                Some(format!(
                    "7d usage exhausted; resets {}",
                    row.seven_day_reset_local.as_deref().unwrap_or("?")
                ))
            } else {
                None
            };
            HealthRow {
                account: row.account.clone(),
                email: row.email.clone(),
                plan: row.plan.clone(),
                state: row.state.clone(),
                five_hour_left: row.five_hour_left.clone(),
                five_hour_reset_local: row.five_hour_reset_local.clone(),
                seven_day_left: row.seven_day_left.clone(),
                seven_day_reset_local: row.seven_day_reset_local.clone(),
                usable_now: reason.is_none() && row.state == "usable",
                reason,
            }
        })
        .collect::<Vec<_>>();
    let suggested_account = rows
        .iter()
        .filter(|row| row.usable_now)
        .max_by(|left, right| {
            let left_score = account_usage_score(
                left.five_hour_left.as_deref(),
                left.seven_day_left.as_deref(),
            );
            let right_score = account_usage_score(
                right.five_hour_left.as_deref(),
                right.seven_day_left.as_deref(),
            );
            left_score.total_cmp(&right_score)
        })
        .map(|row| row.account.clone());
    let warnings = rows
        .iter()
        .filter_map(|row| {
            row.reason
                .as_ref()
                .map(|reason| format!("{}: {reason}", row.account))
        })
        .collect::<Vec<_>>();
    HealthReport {
        ok: warnings.is_empty(),
        suggested_account,
        warnings,
        rows,
    }
}

fn state_recovery_message(state: &str) -> String {
    match state {
        "quarantined:auth_expired" => {
            "re-login required: run `cdx login` for this account".to_string()
        }
        "quarantined:subscription_inactive" => {
            "subscription inactive; account is not usable".to_string()
        }
        "quarantined:free_plan" | "free" => "free plan; account is not usable".to_string(),
        other => format!("not usable: {other}"),
    }
}

fn usage_error_recovery_message(state: &str, error: &str) -> String {
    if state == "quarantined:auth_expired"
        || cdx_wrapper::v2::launch::auth_error_is_invalidated(error)
    {
        "re-login required: run `cdx login` for this account".to_string()
    } else {
        error.to_string()
    }
}

fn account_usage_score(five: Option<&str>, seven: Option<&str>) -> f64 {
    let five = parse_percent(five).unwrap_or(0.0);
    let seven = parse_percent(seven).unwrap_or(0.0);
    five.min(seven)
}

fn parse_percent(value: Option<&str>) -> Option<f64> {
    value?.trim().trim_end_matches('%').parse::<f64>().ok()
}

fn print_health_report(report: &HealthReport) {
    println!(
        "suggested account: {}",
        report.suggested_account.as_deref().unwrap_or("none")
    );
    println!("{:<42} {:>5} {:>5}  state", "account", "5h", "7d");
    for row in &report.rows {
        println!(
            "{:<42} {:>5} {:>5}  {}",
            row.account,
            row.five_hour_left.as_deref().unwrap_or("?"),
            row.seven_day_left.as_deref().unwrap_or("?"),
            row.reason.as_deref().unwrap_or(&row.state)
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
struct UseOptions {
    account: String,
    json: bool,
}

fn parse_use_args(args: &[String]) -> Result<UseOptions> {
    let mut account = None;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_use_help();
                std::process::exit(0);
            }
            "--json" => json = true,
            value if value.starts_with('-') => bail!(
                "unknown argument: {value}\n  example: cdx use personal\n  help: cdx use --help"
            ),
            value => {
                if account.is_some() {
                    bail!("unexpected extra account: {value}\n  example: cdx use personal");
                }
                account = Some(value.to_string());
            }
        }
    }
    let account =
        account.ok_or_else(|| anyhow::anyhow!("missing account\n  example: cdx use personal"))?;
    Ok(UseOptions { account, json })
}

fn print_use_help() {
    println!(
        "\
cdx use - activate a saved cdx account

Usage:
  cdx use <account> [--json]

Options:
  --json  Output the activated account row as JSON"
    );
}

fn run_use(env: &Env, options: &UseOptions) -> Result<i32> {
    ensure_shared_codex(env)?;
    let accounts = discover(env)?;
    let account = match find_account(&accounts, &options.account) {
        Some(account) => account,
        None => {
            let all_accounts = discover_all(env)?;
            if let Some(account) = find_account(&all_accounts, &options.account) {
                bail!(
                    "account {} is not usable ({})\n  run: cdx list --all",
                    options.account,
                    list_row(account, None, None).state
                );
            }
            bail!(
                "{}",
                unknown_account_error("cdx use", &options.account, &accounts)
            );
        }
    };
    verify_account_plan_before_use(env, account)?;

    let accounts = discover(env)?;
    let account = find_account(&accounts, &options.account).ok_or_else(|| {
        anyhow::anyhow!(
            "account {} is not usable after subscription verification\n  run: cdx list --all",
            options.account
        )
    })?;
    activate_account(env, account)?;
    let active = read_marker(env, ".active_account");
    let touched = read_marker(env, ".touched_account");
    let row = list_row(account, active.as_deref(), touched.as_deref());
    if options.json {
        println!("{}", serde_json::to_string_pretty(&row)?);
    } else {
        println!("Active account set to: {}", account.key);
    }
    Ok(0)
}

fn verify_account_plan_before_use(env: &Env, account: &Account) -> Result<()> {
    let temp_home = env
        .base_home
        .join("tmp")
        .join(format!("cdx-use-plan-{}", uuid::Uuid::new_v4()));
    let result = (|| {
        fs::create_dir_all(&temp_home)
            .with_context(|| format!("failed to create {}", temp_home.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp_home, fs::Permissions::from_mode(0o700))
                .with_context(|| format!("failed to chmod {}", temp_home.display()))?;
        }
        let temp_auth = temp_home.join("auth.json");
        fs::copy(&account.auth_file, &temp_auth)
            .with_context(|| format!("failed to copy {}", account.auth_file.display()))?;
        ensure_owner_only_file(&temp_auth)?;

        let report = match run_app_server_usage_for_home(&temp_home) {
            Ok(report) => report,
            Err(err) => {
                let message = err.to_string();
                if auth_error_is_invalidated(&message) {
                    quarantine_account(env, &account.key, "auth_expired", None)?;
                    bail!(
                        "saved auth for account {} is expired or revoked; quarantined until you run `cdx login` for it",
                        account.key
                    );
                }
                return Err(err).with_context(|| {
                    format!(
                        "failed to verify Codex account subscription before activating {}",
                        account.key
                    )
                });
            }
        };
        let plan_type = report_plan_type(&report).ok_or_else(|| {
            anyhow::anyhow!(
                "Codex account plan was not present in app-server account/rate-limit data; refusing to activate account {}",
                account.key
            )
        })?;
        let lane_key = normalize_lane_key(&plan_type);
        if lane_key == "free" {
            quarantine_account(env, &account.key, "subscription_inactive", Some(&plan_type))?;
            bail!(
                "account {} no longer has an active Codex subscription; quarantined and not activated",
                account.key
            );
        }
        if lane_key.is_empty() || lane_key == "unknown" {
            bail!(
                "Codex account plan is unknown ({plan_type}); refusing to activate account {}",
                account.key
            );
        }
        update_account_plan(env, &account.key, &plan_type, &lane_key)?;
        Ok(())
    })();
    let cleanup = fs::remove_dir_all(&temp_home);
    match (result, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(err)) => {
            eprintln!(
                "cdx use: warning: temp plan-check home was left at {}: {err}",
                temp_home.display()
            );
            Ok(())
        }
        (Err(err), Ok(())) => Err(err),
        (Err(err), Err(cleanup_err)) => {
            eprintln!(
                "cdx use: warning: temp plan-check home was left at {}: {cleanup_err}",
                temp_home.display()
            );
            Err(err)
        }
    }
}

#[derive(Debug, serde::Serialize)]
struct ListRow {
    account: String,
    email: String,
    plan: String,
    state: String,
    context: String,
    markers: Vec<String>,
    last_plan_seen_at: String,
}

fn list_row(account: &Account, active: Option<&str>, touched: Option<&str>) -> ListRow {
    let metadata = &account.metadata;
    let quarantine_reason = metadata.quarantine_reason.trim();
    let plan = if metadata.lane_key.trim().is_empty() {
        "unknown"
    } else {
        metadata.lane_key.trim()
    }
    .to_string();
    let mut markers = Vec::new();
    if active == Some(account.key.as_str()) {
        markers.push("active".to_string());
    }
    if touched == Some(account.key.as_str()) {
        markers.push("touched".to_string());
    }
    let state = if !quarantine_reason.is_empty() {
        format!("quarantined:{quarantine_reason}")
    } else if plan == "free" {
        "free".to_string()
    } else if !metadata.imported_from.trim().is_empty()
        || matches!(
            metadata.auth_source.trim().to_ascii_lowercase().as_str(),
            "cliproxy_import" | "bootstrap_import"
        )
    {
        "imported".to_string()
    } else {
        "usable".to_string()
    };
    let context = if state == "quarantined:auth_expired" {
        "run cdx login".to_string()
    } else if state == "quarantined:subscription_inactive" {
        "subscription inactive".to_string()
    } else {
        String::new()
    };
    ListRow {
        account: account.key.clone(),
        email: metadata.email.trim().to_string(),
        plan,
        state,
        context,
        markers,
        last_plan_seen_at: metadata.last_plan_seen_at.trim().to_string(),
    }
}

fn annotate_duplicate_contexts(rows: &mut [ListRow]) {
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    for row in rows.iter() {
        let email = row.email.trim().to_ascii_lowercase();
        if !email.is_empty() {
            *counts.entry(email).or_default() += 1;
        }
    }
    for row in rows {
        let email = row.email.trim().to_ascii_lowercase();
        if counts.get(&email).copied().unwrap_or(0) > 1 && row.context.trim().is_empty() {
            row.context = row
                .account
                .split_once("--")
                .map(|(_, suffix)| suffix.to_string())
                .unwrap_or_else(|| "base".to_string());
        }
    }
}

fn print_list_rows(rows: &[ListRow]) {
    if rows.is_empty() {
        println!("No usable cdx accounts found.");
        println!(
            "Run `cdx login` to add one, or `cdx list --all` to include quarantined accounts."
        );
        return;
    }
    println!(
        "{:<42}  {:<32}  {:<10}  {:<28}  {:<24}  markers",
        "account", "email", "plan", "state", "context"
    );
    for row in rows {
        println!(
            "{:<42}  {:<32}  {:<10}  {:<28}  {:<24}  {}",
            row.account,
            empty_dash(&row.email),
            empty_dash(&row.plan),
            row.state,
            empty_dash(&row.context),
            if row.markers.is_empty() {
                "-".to_string()
            } else {
                row.markers.join(",")
            }
        );
    }
}

fn empty_dash(value: &str) -> &str {
    if value.trim().is_empty() { "-" } else { value }
}

fn read_marker(env: &Env, marker: &str) -> Option<String> {
    std::fs::read_to_string(env.accounts_root.join(marker))
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[derive(Debug, Default, PartialEq, Eq)]
struct DoctorOptions {
    json: bool,
    deep: bool,
}

fn parse_doctor_args(args: &[String]) -> Result<DoctorOptions> {
    let mut options = DoctorOptions::default();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_doctor_help();
                std::process::exit(0);
            }
            "--json" => options.json = true,
            "--deep" => options.deep = true,
            value => bail!(
                "unknown argument: {value}\n  example: cdx doctor --deep --json\n  help: cdx doctor --help"
            ),
        }
    }
    Ok(options)
}

fn print_doctor_help() {
    println!(
        "\
cdx doctor - check shared-auth wrapper state

Usage:
  cdx doctor [--json] [--deep]

Checks:
  active account marker
  shared ~/.codex-cli/auth.json presence
  shared auth matches the active account snapshot
  cdx lock status
  usage cache identity
  live token validity through Codex app-server RPC

Deep checks:
  Codex Desktop app install/auth/bundled-codex discovery
  Desktop usage through temporary auth snapshot
  Desktop probe temp-home cleanup"
    );
}

#[derive(Debug, PartialEq, Eq)]
struct ExplainOptions {
    account: String,
    json: bool,
}

fn parse_explain_args(args: &[String]) -> Result<ExplainOptions> {
    let mut account = None;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_explain_help();
                std::process::exit(0);
            }
            "--json" => json = true,
            value if value.starts_with('-') => bail!(
                "unknown argument: {value}\n  example: cdx explain personal\n  help: cdx explain --help"
            ),
            value => {
                if account.is_some() {
                    bail!("unexpected extra account: {value}\n  example: cdx explain personal");
                }
                account = Some(value.to_string());
            }
        }
    }
    let account = account
        .ok_or_else(|| anyhow::anyhow!("missing account\n  example: cdx explain personal"))?;
    Ok(ExplainOptions { account, json })
}

fn print_explain_help() {
    println!(
        "\
cdx explain - explain one saved cdx account

Usage:
  cdx explain <account> [--json]

Shows:
  saved email, plan, state, identity suffix, workspace hint, live usage when launchable"
    );
}

#[derive(Debug, serde::Serialize)]
struct ExplainRow {
    account: String,
    email: String,
    plan: String,
    state: String,
    identity: String,
    workspace: String,
    auth_source: String,
    last_plan_seen_at: String,
    five_hour_left: Option<String>,
    five_hour_reset_local: Option<String>,
    seven_day_left: Option<String>,
    seven_day_reset_local: Option<String>,
    usage_source: Option<String>,
    usage_error: Option<String>,
}

fn run_explain(env: &Env, options: &ExplainOptions) -> Result<i32> {
    ensure_shared_codex(env)?;
    let accounts = discover_all(env)?;
    let active = read_marker(env, ".active_account");
    let touched = read_marker(env, ".touched_account");
    let account = find_account(&accounts, &options.account).ok_or_else(|| {
        anyhow::anyhow!(
            "{}",
            unknown_account_error("cdx explain", &options.account, &accounts)
        )
    })?;
    let row = list_row(account, active.as_deref(), touched.as_deref());
    let mut explain = explain_row(account, &row);
    if row.state == "usable" {
        match probe_account_usage_live(env, &account.key) {
            Ok(snapshot) => {
                explain.usage_source = Some(snapshot.source.clone());
                if let Some(limit) = codex_rate_limit(&snapshot) {
                    if let Some(primary) = &limit.primary {
                        explain.five_hour_left = primary.remaining_percent.map(format_percent);
                        explain.five_hour_reset_local = local_reset_time(primary);
                    }
                    if let Some(secondary) = &limit.secondary {
                        explain.seven_day_left = secondary.remaining_percent.map(format_percent);
                        explain.seven_day_reset_local = local_reset_time(secondary);
                    }
                }
                explain.usage_error = snapshot.error;
            }
            Err(err) => explain.usage_error = Some(err.to_string()),
        }
    } else {
        explain.usage_error = Some("not launchable; usage probe skipped".to_string());
    }
    if options.json {
        println!("{}", serde_json::to_string_pretty(&explain)?);
    } else {
        print_explain_row(&explain);
    }
    Ok(if explain.usage_error.is_some() && row.state == "usable" {
        1
    } else {
        0
    })
}

fn explain_row(account: &Account, row: &ListRow) -> ExplainRow {
    ExplainRow {
        account: account.key.clone(),
        email: row.email.clone(),
        plan: row.plan.clone(),
        state: row.state.clone(),
        identity: short_identity(&account.metadata.identity_key),
        workspace: workspace_label(account),
        auth_source: account.metadata.auth_source.trim().to_string(),
        last_plan_seen_at: row.last_plan_seen_at.clone(),
        five_hour_left: None,
        five_hour_reset_local: None,
        seven_day_left: None,
        seven_day_reset_local: None,
        usage_source: None,
        usage_error: None,
    }
}

fn short_identity(value: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        return "-".to_string();
    }
    let suffix = value
        .chars()
        .rev()
        .take(8)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    if let Some((prefix, _)) = value.split_once(':') {
        format!("{prefix}:...{suffix}")
    } else {
        format!("...{suffix}")
    }
}

fn workspace_label(account: &Account) -> String {
    let title = account.metadata.workspace_title.trim();
    let key = account.metadata.workspace_key.trim();
    match (title.is_empty(), key.is_empty()) {
        (false, false) => format!("{title} ({})", short_identity(key)),
        (false, true) => title.to_string(),
        (true, false) => short_identity(key),
        (true, true) => "-".to_string(),
    }
}

fn format_percent(value: f64) -> String {
    if value.fract().abs() < f64::EPSILON {
        format!("{}%", value as i64)
    } else {
        format!("{value:.1}%")
    }
}

fn print_explain_row(row: &ExplainRow) {
    println!("account: {}", row.account);
    println!("email: {}", empty_dash(&row.email));
    println!("plan: {}", empty_dash(&row.plan));
    println!("state: {}", row.state);
    println!("identity: {}", row.identity);
    println!("workspace: {}", row.workspace);
    println!("auth source: {}", empty_dash(&row.auth_source));
    println!("last plan seen: {}", empty_dash(&row.last_plan_seen_at));
    println!(
        "5h: {} reset {}",
        row.five_hour_left.as_deref().unwrap_or("?"),
        row.five_hour_reset_local.as_deref().unwrap_or("?")
    );
    println!(
        "7d: {} reset {}",
        row.seven_day_left.as_deref().unwrap_or("?"),
        row.seven_day_reset_local.as_deref().unwrap_or("?")
    );
    println!(
        "usage source: {}",
        row.usage_source.as_deref().unwrap_or("-")
    );
    if let Some(error) = &row.usage_error {
        println!("usage note: {error}");
    }
}

fn run_helper(binary: &str, args: &[String]) -> Result<std::process::ExitStatus> {
    let helper = resolve_helper_binary(binary)?;
    Command::new(&helper)
        .args(args)
        .status()
        .with_context(|| format!("failed to launch {}", helper.display()))
}

fn resolve_helper_binary(binary: &str) -> Result<PathBuf> {
    if binary == "codex-account"
        && let Ok(value) = std::env::var("CDX_CODEX_ACCOUNT_BIN")
    {
        let path = PathBuf::from(value);
        if path.exists() {
            return Ok(path);
        }
    }
    let name = binary_name(binary);
    if let Ok(current) = std::env::current_exe() {
        if let Some(dir) = current.parent() {
            let sibling = dir.join(&name);
            if sibling.exists() {
                return Ok(sibling);
            }
        }
    }
    which::which(&name).with_context(|| format!("failed to locate {name}"))
}

fn binary_name(binary: &str) -> String {
    if cfg!(windows) {
        format!("{binary}.exe")
    } else {
        binary.to_string()
    }
}

fn exit_code(code: Option<i32>) -> i32 {
    match code {
        Some(code) if (0..=255).contains(&code) => code,
        Some(_) => 1,
        None => 1,
    }
}

fn parse_args(args: Vec<String>) -> Result<(Option<String>, Vec<String>)> {
    let mut requested_account = None;
    let mut codex_args = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--" => {
                codex_args.extend(iter);
                break;
            }
            "--account" => {
                let account = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!(missing_account_value_error("cdx")))?;
                requested_account = Some(account);
            }
            value if value.starts_with("--account=") => {
                requested_account = Some(value["--account=".len()..].to_string());
            }
            _ => codex_args.push(arg),
        }
    }
    Ok((requested_account, codex_args))
}

fn select_account<'a>(
    env: &Env,
    accounts: &'a [Account],
    requested_account: Option<&str>,
) -> Result<&'a Account> {
    if let Some(key) = requested_account {
        if let Some(account) = find_account(accounts, key) {
            return Ok(account);
        }
        bail!("{}", unknown_account_error("cdx", key, accounts));
    }
    if let Ok(key) = std::env::var("CDX_ACCOUNT") {
        if let Some(account) = find_account(accounts, key.trim()) {
            return Ok(account);
        }
    }
    for marker in [".active_account", ".touched_account"] {
        if let Some(account) = std::fs::read_to_string(env.accounts_root.join(marker))
            .ok()
            .and_then(|value| find_account(accounts, value.trim()))
        {
            return Ok(account);
        }
    }
    if accounts.len() == 1 {
        return Ok(&accounts[0]);
    }
    prompt_for_account(accounts)
}

fn find_account<'a>(accounts: &'a [Account], key: &str) -> Option<&'a Account> {
    accounts.iter().find(|account| account.key == key)
}

fn prompt_for_account(accounts: &[Account]) -> Result<&Account> {
    if !std::io::stdin().is_terminal() {
        let keys = accounts
            .iter()
            .map(|account| account.key.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        bail!(
            "multiple accounts available; pass --account <name>\n  example: cdx --account <name>\n  accounts: {keys}"
        );
    }
    eprintln!("Select Codex account:");
    for (index, account) in accounts.iter().enumerate() {
        eprintln!("  {}) {}", index + 1, account.key);
    }
    eprint!("Account number: ");
    std::io::stderr().flush()?;
    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    let selected = input
        .trim()
        .parse::<usize>()
        .ok()
        .and_then(|index| accounts.get(index.saturating_sub(1)))
        .ok_or_else(|| {
            anyhow::anyhow!("invalid account selection; enter a number from the list")
        })?;
    Ok(selected)
}

fn missing_account_value_error(command: &str) -> String {
    format!("--account requires a value\n  example: {command} --account personal")
}

fn unknown_account_error(command: &str, requested: &str, accounts: &[Account]) -> String {
    let keys = accounts
        .iter()
        .map(|account| account.key.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "unknown account: {requested}\n  example: {command} --account <name>\n  accounts: {keys}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static TEST_ENV_LOCK: Mutex<()> = Mutex::new(());

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn cdx_management_commands_route_to_account_helper() {
        assert_eq!(
            cdx_subcommand_helper(&args(&["list"])),
            Some(("cdx-list", args(&[])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["active"])),
            Some(("cdx-active", args(&[])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["use", "alice"])),
            Some(("cdx-use", args(&["alice"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["explain", "alice"])),
            Some(("cdx-explain", args(&["alice"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["migrate"])),
            Some(("codex-account", args(&["migrate"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["install"])),
            Some(("codex-account", args(&["install"])))
        );
    }

    #[test]
    fn cdx_list_args_parse_native_options() {
        assert_eq!(
            parse_list_args(&args(&["--json", "--all"])).unwrap(),
            ListOptions {
                json: true,
                all: true
            }
        );
        assert!(parse_list_args(&args(&["--old-quota"])).is_err());
    }

    #[test]
    fn cdx_active_args_parse_native_options() {
        assert_eq!(
            parse_active_args(&args(&["--json"])).unwrap(),
            ActiveOptions { json: true }
        );
        assert!(parse_active_args(&args(&["--old-helper"])).is_err());
    }

    #[test]
    fn cdx_use_args_parse_native_options() {
        assert_eq!(
            parse_use_args(&args(&["alice", "--json"])).unwrap(),
            UseOptions {
                account: "alice".to_string(),
                json: true
            }
        );
        assert!(parse_use_args(&args(&[])).is_err());
        assert!(parse_use_args(&args(&["alice", "bob"])).is_err());
    }

    #[test]
    fn cdx_explain_args_parse_native_options() {
        assert_eq!(
            parse_explain_args(&args(&["alice", "--json"])).unwrap(),
            ExplainOptions {
                account: "alice".to_string(),
                json: true
            }
        );
        assert!(parse_explain_args(&args(&[])).is_err());
        assert!(parse_explain_args(&args(&["alice", "bob"])).is_err());
    }

    #[test]
    fn cdx_doctor_routes_to_native_v2_doctor() {
        assert_eq!(
            cdx_subcommand_helper(&args(&["doctor", "--json"])),
            Some(("cdx-doctor", args(&["--json"])))
        );
    }

    #[test]
    fn cdx_doctor_args_parse_deep_json() {
        assert_eq!(
            parse_doctor_args(&args(&["--deep", "--json"])).unwrap(),
            DoctorOptions {
                json: true,
                deep: true
            }
        );
        assert!(parse_doctor_args(&args(&["--all"])).is_err());
    }

    #[test]
    fn cdx_login_and_usage_route_to_dedicated_helpers() {
        assert_eq!(
            cdx_subcommand_helper(&args(&["login", "--account", "work"])),
            Some(("cdxlogin", args(&["--account", "work"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["usage", "--json"])),
            Some(("cdxusage", args(&["--json"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["usage", "--all", "--json"])),
            Some(("cdxusage", args(&["--all", "--json"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["status", "--json"])),
            Some(("cdx-status", args(&["--json"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["config", "guard", "--json"])),
            Some(("cdx-config", args(&["guard", "--json"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["health", "--all", "--json"])),
            Some(("cdx-health", args(&["--all", "--json"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["app", "status", "--json"])),
            Some(("cdx-app", args(&["status", "--json"])))
        );
    }

    #[test]
    fn cdx_config_and_health_parse_native_options() {
        assert_eq!(
            parse_config_args(&args(&["guard", "--json", "--check"])).unwrap(),
            ConfigOptions {
                json: true,
                check: true
            }
        );
        assert_eq!(
            parse_health_args(&args(&["--all", "--json"])).unwrap(),
            HealthOptions {
                json: true,
                all: true
            }
        );
        assert!(parse_config_args(&args(&[])).is_err());
        assert!(parse_health_args(&args(&["--bad"])).is_err());
    }

    #[test]
    fn health_report_warns_for_newly_quarantined_rows() {
        let usage = UsageAllReport {
            active_restored_to: None,
            total_accounts_all: 2,
            usable_accounts: 1,
            quarantined_or_nonusable: 1,
            rows: vec![
                cdx_wrapper::v2::usage::UsageAllRow {
                    account: "paid".to_string(),
                    email: "paid@example.com".to_string(),
                    plan: "team".to_string(),
                    state: "usable".to_string(),
                    source: Some("app_server_rpc".to_string()),
                    five_hour_left: Some("100%".to_string()),
                    five_hour_reset_local: Some("May 04 20:00".to_string()),
                    five_hour_reset_unix: Some(1_778_351_400),
                    seven_day_left: Some("70%".to_string()),
                    seven_day_reset_local: Some("May 08 10:00".to_string()),
                    seven_day_reset_unix: Some(1_778_655_600),
                    error: None,
                },
                cdx_wrapper::v2::usage::UsageAllRow {
                    account: "expired-plus".to_string(),
                    email: "expired@example.com".to_string(),
                    plan: "free".to_string(),
                    state: "quarantined:subscription_inactive".to_string(),
                    source: Some("app_server_rpc".to_string()),
                    five_hour_left: Some("100%".to_string()),
                    five_hour_reset_local: Some("May 04 20:00".to_string()),
                    five_hour_reset_unix: Some(1_778_351_400),
                    seven_day_left: Some("100%".to_string()),
                    seven_day_reset_local: Some("May 08 10:00".to_string()),
                    seven_day_reset_unix: Some(1_778_655_600),
                    error: None,
                },
            ],
        };

        let report = health_report_from_usage(&usage);

        assert_eq!(report.suggested_account.as_deref(), Some("paid"));
        assert!(!report.ok);
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("expired-plus: subscription inactive"))
        );
    }

    #[test]
    fn health_report_warns_for_expired_auth_rows() {
        let usage = UsageAllReport {
            active_restored_to: None,
            total_accounts_all: 1,
            usable_accounts: 0,
            quarantined_or_nonusable: 1,
            rows: vec![cdx_wrapper::v2::usage::UsageAllRow {
                account: "expired-auth".to_string(),
                email: "expired@example.com".to_string(),
                plan: "team".to_string(),
                state: "quarantined:auth_expired".to_string(),
                source: Some("status_stdin_fallback".to_string()),
                five_hour_left: None,
                five_hour_reset_local: None,
                five_hour_reset_unix: None,
                seven_day_left: None,
                seven_day_reset_local: None,
                seven_day_reset_unix: None,
                error: Some("401 Unauthorized token_expired".to_string()),
            }],
        };

        let report = health_report_from_usage(&usage);

        assert_eq!(report.suggested_account, None);
        assert!(!report.ok);
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("expired-auth: re-login required"))
        );
    }

    #[test]
    #[cfg(unix)]
    fn cdx_use_plan_check_quarantines_free_without_activating() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let env = Env {
            base_home: dir.path().to_path_buf(),
            accounts_root: dir.path().join(".codex-accounts"),
            shared_codex_dir: dir.path().join(".codex-cli"),
            shared_auth_file: dir.path().join(".codex-cli/auth.json"),
            session_index_file: dir.path().join(".codex-cli/session_index.jsonl"),
        };
        let account = Account {
            key: "expired-plus".to_string(),
            root: env.accounts_root.join("expired-plus"),
            auth_file: env
                .accounts_root
                .join("expired-plus")
                .join(".codex/auth.json"),
            metadata: cdx_wrapper::v2::accounts::AccountMetadata {
                lane_key: "plus".to_string(),
                auth_source: "fresh_login".to_string(),
                ..cdx_wrapper::v2::accounts::AccountMetadata::default()
            },
        };
        fs::create_dir_all(account.auth_file.parent().unwrap()).unwrap();
        fs::write(
            &account.auth_file,
            "{\"agent_identity\":{\"account_id\":\"acct-expired\"},\"tokens\":{}}\n",
        )
        .unwrap();
        fs::write(
            env.accounts_root.join("expired-plus/.codex-account.json"),
            r#"{"label":"expired-plus","lane_key":"plus","auth_source":"fresh_login"}"#,
        )
        .unwrap();
        let fake_codex = dir.path().join("fake-bin/codex");
        fs::create_dir_all(fake_codex.parent().unwrap()).unwrap();
        fs::write(
            &fake_codex,
            r#"#!/bin/sh
set -eu
if [ "${*#*app-server}" != "$*" ]; then
  while IFS= read -r line; do
    case "$line" in
      *'"method":"initialize"'*) printf '%s\n' '{"id":1,"result":{}}' ;;
      *'"method":"account/read"'*) printf '%s\n' '{"id":2,"result":{"account":{"type":"chatgpt","email":"expired@example.com","planType":"free"}}}' ;;
      *'"method":"account/rateLimits/read"'*) printf '%s\n' '{"id":3,"result":{"rateLimitsByLimitId":{"codex":{"limitId":"codex","planType":"free","primary":{"usedPercent":0,"windowDurationMins":300,"resetsAt":1775167629}}}}}' ;;
    esac
  done
  exit 0
fi
exit 1
"#,
        )
        .unwrap();
        let mut perms = fs::metadata(&fake_codex).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_codex, perms).unwrap();
        let previous = std::env::var_os("REAL_CODEX_BIN");
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
        }

        let error = verify_account_plan_before_use(&env, &account)
            .expect_err("free account should not activate")
            .to_string();

        match previous {
            Some(value) => unsafe { std::env::set_var("REAL_CODEX_BIN", value) },
            None => unsafe { std::env::remove_var("REAL_CODEX_BIN") },
        }
        assert!(error.contains("no longer has an active Codex subscription"));
        assert!(!env.shared_auth_file.exists());
        assert!(!env.accounts_root.join(".active_account").exists());
        let metadata =
            fs::read_to_string(env.accounts_root.join("expired-plus/.codex-account.json")).unwrap();
        assert!(metadata.contains(r#""lane_key": "free""#));
        assert!(metadata.contains(r#""quarantine_reason": "subscription_inactive""#));
        let leftover_plan_homes = fs::read_dir(dir.path().join("tmp"))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with("cdx-use-plan-")
                    })
                    .count()
            })
            .unwrap_or(0);
        assert_eq!(leftover_plan_homes, 0);
    }

    #[test]
    fn config_guard_removes_desktop_unsupported_service_tier_values() {
        let mut contents = r#"
model = "gpt-5.5"
service_tier = "flex"

[features]
service_tier = "flex"
"#
        .to_string();
        let mut changes = Vec::new();

        remove_toml_assignment_values(
            &mut contents,
            None,
            "service_tier",
            &["fast", "flex"],
            &mut changes,
        );

        let root_section = contents.split("[features]").next().unwrap_or_default();
        assert!(!root_section.contains(r#"service_tier = "flex""#));
        assert!(contents.contains("[features]\nservice_tier = \"flex\""));
        assert_eq!(changes, vec!["removed unsupported service_tier override"]);
    }

    #[test]
    #[cfg(unix)]
    fn config_guard_preserves_regular_cli_config_and_leaves_desktop_config_alone() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env {
            base_home: dir.path().to_path_buf(),
            accounts_root: dir.path().join(".codex-accounts"),
            shared_codex_dir: dir.path().join(".codex-cli"),
            shared_auth_file: dir.path().join(".codex-cli/auth.json"),
            session_index_file: dir.path().join(".codex-cli/session_index.jsonl"),
        };
        let cli_config = env.shared_codex_dir.join("config.toml");
        let desktop_config = env.base_home.join(".codex/config.toml");
        fs::create_dir_all(cli_config.parent().unwrap()).unwrap();
        fs::create_dir_all(desktop_config.parent().unwrap()).unwrap();
        fs::write(
            &cli_config,
            "model = \"gpt-5.5-fast\"\ncli_only = \"preserve-me\"\n",
        )
        .unwrap();
        fs::write(
            &desktop_config,
            "model = \"desktop-model\"\ndesktop_only = \"do-not-touch\"\n",
        )
        .unwrap();

        let code = run_config(
            &env,
            &ConfigOptions {
                json: false,
                check: false,
            },
        )
        .unwrap();

        assert_eq!(code, 0);
        let cli_contents = fs::read_to_string(&cli_config).unwrap();
        assert!(cli_contents.contains("cli_only = \"preserve-me\""));
        assert!(cli_contents.contains("model = \"gpt-5.5\""));
        assert!(cli_contents.contains("cli_auth_credentials_store = \"file\""));
        assert!(
            !fs::symlink_metadata(&cli_config)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(&desktop_config).unwrap(),
            "model = \"desktop-model\"\ndesktop_only = \"do-not-touch\"\n"
        );
    }

    #[test]
    fn cdx_native_codex_args_do_not_route_to_helpers() {
        assert_eq!(cdx_subcommand_helper(&args(&["exec", "echo hi"])), None);
        assert_eq!(cdx_subcommand_helper(&args(&["--", "list"])), None);
        assert_eq!(cdx_subcommand_helper(&args(&["--account", "work"])), None);
        assert_eq!(
            cdx_subcommand_helper(&args(&["account", "list"])),
            Some(("cdx-removed-account-alias", args(&["account", "list"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["accounts"])),
            Some(("cdx-removed-account-alias", args(&["accounts"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["rename", "alice", "work"])),
            Some((
                "cdx-removed-legacy-subcommand",
                args(&["rename", "alice", "work"])
            ))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["quota"])),
            Some(("cdx-removed-legacy-subcommand", args(&["quota"])))
        );
    }

    #[test]
    fn cdx_help_is_handled_before_native_launch() {
        assert!(matches!(
            run_cdx_subcommand(&args(&["--help"])),
            Ok(Some(0))
        ));
    }
}
