use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::{
    Env,
    accounts::{
        Account, discover, discover_all, normalize_lane_key, quarantine_account,
        update_account_plan,
    },
    usage::{
        UsageAccountIdentity, UsageRateLimit, local_reset_time, report_plan_type,
        run_app_server_usage_for_home_with_codex,
    },
};
use crate::ensure_owner_only_file;
use crate::v2::launch::auth_error_is_invalidated;

const DESKTOP_BUNDLED_PLUGIN_IDS: &[&str] =
    &["browser-use@openai-bundled", "computer-use@openai-bundled"];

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
    pub desktop_account: Option<String>,
    pub desktop_account_match: String,
    pub account_identity: Option<UsageAccountIdentity>,
    pub plan: Option<String>,
    pub rate_limits: Vec<UsageRateLimit>,
    pub five_hour_left: Option<String>,
    pub five_hour_reset_local: Option<String>,
    pub seven_day_left: Option<String>,
    pub seven_day_reset_local: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DesktopUseResult {
    pub account: String,
    pub desktop_auth_file: String,
    pub backup_file: Option<String>,
    pub desktop_app_running: bool,
    pub note: String,
    pub usage: DesktopUsageSnapshot,
}

pub fn run_app(args: &[String]) -> Result<i32> {
    let options = parse_app_args(args)?;
    let env = Env::load();
    match &options.command {
        AppCommand::Status => run_status(&env, options.json),
        AppCommand::Usage | AppCommand::Active => run_usage(&env, options.json),
        AppCommand::Use { account } => run_use(&env, account, options.json),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AppCommand {
    Status,
    Usage,
    Active,
    Use { account: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--json" => json = true,
            "status" => command = AppCommand::Status,
            "usage" => command = AppCommand::Usage,
            "active" => command = AppCommand::Active,
            "use" => {
                let account = iter
                    .next()
                    .ok_or_else(|| anyhow!("missing account\n  example: cdx app use personal"))?;
                if account.starts_with('-') {
                    bail!("missing account\n  example: cdx app use personal");
                }
                command = AppCommand::Use {
                    account: account.to_string(),
                };
            }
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
  cdx app use <account> [--json]

Notes:
  cdx app reads Desktop auth from ~/.codex/auth.json by copying it to a temp home.
  cdx app use writes exactly one saved cdx account into Desktop ~/.codex/auth.json."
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

fn run_use(env: &Env, account_key: &str, json: bool) -> Result<i32> {
    let result = desktop_use(env, account_key)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        print_desktop_use(&result);
    }
    Ok(0)
}

pub fn desktop_status(env: &Env) -> Result<DesktopStatus> {
    let desktop_home = desktop_home(env);
    let auth = desktop_home.join("auth.json");
    let socket = desktop_control_socket(&desktop_home);
    let desktop_pids = match desktop_app_process_needle() {
        Some(needle) => matching_pids(needle)?,
        None => Vec::new(),
    };
    let server_pids = match desktop_app_server_process_needle() {
        Some(needle) => matching_pids(needle)?,
        None => Vec::new(),
    };
    let bundled_codex = bundled_codex().filter(|path| path.exists());
    let desktop_app_installed = desktop_app_path().is_some_and(|path| path.exists());
    let live_proxy_available = socket.exists();
    let note = if !desktop_bridge_supported() {
        "Desktop bridge is not implemented for this platform; CLI account switching still works."
            .to_string()
    } else if !desktop_app_installed {
        "Codex Desktop was not found at the expected app path; set CDX_DESKTOP_APP and CDX_DESKTOP_CODEX if this install uses a custom location."
            .to_string()
    } else if live_proxy_available {
        "Desktop control socket is present; proxy attach may be possible.".to_string()
    } else if !server_pids.is_empty() {
        "Desktop app-server is running in stdio mode; cdx uses a temp auth snapshot instead."
            .to_string()
    } else {
        "Desktop app-server is not running; cdx can still inspect saved Desktop auth.".to_string()
    };
    Ok(DesktopStatus {
        desktop_app_installed,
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

fn desktop_use(env: &Env, account_key: &str) -> Result<DesktopUseResult> {
    let accounts = discover(env)?;
    let account = find_account(&accounts, account_key).ok_or_else(|| {
        let all_accounts = discover_all(env).unwrap_or_default();
        if let Some(account) = find_account(&all_accounts, account_key) {
            anyhow!(
                "account {account_key} is not usable for Desktop activation ({})",
                desktop_account_state(account)
            )
        } else {
            anyhow!("unknown account: {account_key}\n  run: cdx list")
        }
    })?;
    verify_saved_account_plan_for_desktop(env, account)?;

    let desktop_home = desktop_home(env);
    let desktop_auth = desktop_home.join("auth.json");
    fs::create_dir_all(&desktop_home)?;
    let backup = backup_desktop_auth(&desktop_auth)?;
    let bytes = fs::read(&account.auth_file)
        .with_context(|| format!("failed to read {}", account.auth_file.display()))?;
    crate::atomic_write::atomic_write_bytes(&desktop_auth, &bytes)?;
    ensure_owner_only_file(&desktop_auth)?;
    repair_desktop_bundled_plugins(env)?;
    clear_stale_desktop_remote_host(env)?;

    let status = desktop_status(env)?;
    let usage = desktop_usage(env)?;
    let note = if status.desktop_app_running && !status.live_proxy_available {
        "Desktop auth was replaced. This Desktop build has no control socket, so the running app may reload it on the next auth read; restart Codex.app if the visible UI still shows the previous account.".to_string()
    } else if status.desktop_app_running {
        "Desktop auth was replaced while Codex.app is running.".to_string()
    } else {
        "Desktop auth was replaced; Codex.app will use it on next launch.".to_string()
    };
    Ok(DesktopUseResult {
        account: account.key.clone(),
        desktop_auth_file: desktop_auth.display().to_string(),
        backup_file: backup.map(|path| path.display().to_string()),
        desktop_app_running: status.desktop_app_running,
        note,
        usage,
    })
}

pub fn desktop_usage(env: &Env) -> Result<DesktopUsageSnapshot> {
    let desktop_home = desktop_home(env);
    let auth = desktop_home.join("auth.json");
    if !auth.exists() {
        bail!(
            "Codex.app auth not found at {}; open Codex.app and sign in first",
            auth.display()
        );
    }
    let auth_bytes =
        fs::read(&auth).with_context(|| format!("failed to read {}", auth.display()))?;
    let account_match = match_desktop_account(env, &auth_bytes)?;
    let codex = bundled_codex()
        .filter(|path| path.exists())
        .ok_or_else(|| anyhow!("Codex.app bundled codex binary not found"))?;
    let temp_home = create_temp_desktop_probe_home(env)?;
    let result = (|| {
        let temp_auth = temp_home.join("auth.json");
        fs::copy(&auth, &temp_auth)
            .with_context(|| format!("failed to copy {}", auth.display()))?;
        ensure_owner_only_file(&temp_auth)?;
        let report = match run_app_server_usage_for_home_with_codex(&temp_home, &codex) {
            Ok(report) => report,
            Err(err) => {
                let message = err.to_string();
                if auth_error_is_invalidated(&message) {
                    if let Some(account) = account_match.account.as_deref() {
                        quarantine_account(env, account, "auth_expired", None)?;
                    }
                    bail!(
                        "Desktop saved auth is expired or revoked; run `cdx login` for the matching account"
                    );
                }
                return Err(err);
            }
        };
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
            desktop_account: account_match.account,
            desktop_account_match: account_match.match_kind,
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
    let cleanup = cleanup_temp_desktop_probe_home(&temp_home);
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

pub fn desktop_probe_cleanup_self_test(env: &Env) -> Result<()> {
    let temp_home = create_temp_desktop_probe_home(env)?;
    let result: Result<()> = (|| {
        let nested = temp_home.join("nested");
        fs::create_dir_all(&nested)?;
        fs::write(nested.join("probe.txt"), b"cdx desktop cleanup probe")?;
        Ok(())
    })();
    let cleanup = cleanup_temp_desktop_probe_home(&temp_home);
    result?;
    cleanup.with_context(|| format!("failed to remove {}", temp_home.display()))?;
    Ok(())
}

fn verify_saved_account_plan_for_desktop(env: &Env, account: &Account) -> Result<()> {
    let codex = bundled_codex()
        .filter(|path| path.exists())
        .ok_or_else(|| anyhow!("Codex.app bundled codex binary not found"))?;
    let temp_home = create_temp_desktop_probe_home(env)?;
    let result = (|| {
        let temp_auth = temp_home.join("auth.json");
        fs::copy(&account.auth_file, &temp_auth)
            .with_context(|| format!("failed to copy {}", account.auth_file.display()))?;
        ensure_owner_only_file(&temp_auth)?;
        let report = match run_app_server_usage_for_home_with_codex(&temp_home, &codex) {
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
                return Err(err);
            }
        };
        let plan_type = report_plan_type(&report).ok_or_else(|| {
            anyhow!("Codex account plan was not present in app-server account/rate-limit data")
        })?;
        let lane_key = normalize_lane_key(&plan_type);
        if lane_key == "free" {
            quarantine_account(env, &account.key, "subscription_inactive", Some(&plan_type))?;
            bail!(
                "account {} no longer has an active Codex subscription; quarantined and not activated for Desktop",
                account.key
            );
        }
        if lane_key.is_empty() || lane_key == "unknown" {
            bail!(
                "Codex account plan is unknown ({plan_type}); refusing to activate account {} for Desktop",
                account.key
            );
        }
        update_account_plan(env, &account.key, &plan_type, &lane_key)?;
        Ok(())
    })();
    let cleanup = cleanup_temp_desktop_probe_home(&temp_home);
    match (result, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(err)) => {
            eprintln!(
                "cdx app: warning: temp probe home was left at {}: {err}",
                temp_home.display()
            );
            Ok(())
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

fn print_desktop_use(result: &DesktopUseResult) {
    println!("Desktop account set to: {}", result.account);
    if let Some(backup) = &result.backup_file {
        println!("Backup: {backup}");
    }
    println!("{}", result.note);
    print_desktop_usage(&result.usage);
}

fn print_desktop_usage(snapshot: &DesktopUsageSnapshot) {
    if let Some(account) = &snapshot.desktop_account {
        println!("cdx account: {account}");
    }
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

#[derive(Debug, Default)]
struct DesktopAccountMatch {
    account: Option<String>,
    match_kind: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct DesktopAuthIdentity {
    email: Option<String>,
    account_id: Option<String>,
    chatgpt_user_id: Option<String>,
    workspace_key: Option<String>,
    fingerprint: String,
}

fn match_desktop_account(env: &Env, desktop_auth: &[u8]) -> Result<DesktopAccountMatch> {
    let Some(desktop_identity) = desktop_auth_identity(desktop_auth) else {
        return Ok(DesktopAccountMatch {
            account: None,
            match_kind: "unreadable".to_string(),
        });
    };
    let accounts = discover_all(env)?;
    let mut exact = Vec::new();
    let mut identity = Vec::new();

    for account in accounts {
        let Ok(bytes) = fs::read(&account.auth_file) else {
            continue;
        };
        let Some(account_identity) = desktop_auth_identity(&bytes) else {
            continue;
        };
        if account_identity.fingerprint == desktop_identity.fingerprint {
            exact.push(account.key.clone());
        } else if strong_identity_match(&desktop_identity, &account_identity) {
            identity.push(account.key.clone());
        }
    }

    exact.sort();
    exact.dedup();
    if exact.len() == 1 {
        return Ok(DesktopAccountMatch {
            account: exact.into_iter().next(),
            match_kind: "exact".to_string(),
        });
    }
    if exact.len() > 1 {
        return Ok(DesktopAccountMatch {
            account: None,
            match_kind: "ambiguous_exact".to_string(),
        });
    }

    identity.sort();
    identity.dedup();
    if identity.len() == 1 {
        Ok(DesktopAccountMatch {
            account: identity.into_iter().next(),
            match_kind: "identity".to_string(),
        })
    } else if identity.len() > 1 {
        Ok(DesktopAccountMatch {
            account: None,
            match_kind: "ambiguous_identity".to_string(),
        })
    } else {
        Ok(DesktopAccountMatch {
            account: None,
            match_kind: "unmatched".to_string(),
        })
    }
}

fn strong_identity_match(left: &DesktopAuthIdentity, right: &DesktopAuthIdentity) -> bool {
    if let (Some(left_workspace), Some(right_workspace)) =
        (&left.workspace_key, &right.workspace_key)
        && left_workspace != right_workspace
    {
        return false;
    }
    if let (Some(left_account), Some(right_account)) = (&left.account_id, &right.account_id)
        && left_account == right_account
    {
        return true;
    }
    if let (Some(left_user), Some(right_user), Some(left_workspace), Some(right_workspace)) = (
        &left.chatgpt_user_id,
        &right.chatgpt_user_id,
        &left.workspace_key,
        &right.workspace_key,
    ) {
        return left_user == right_user && left_workspace == right_workspace;
    }
    false
}

fn desktop_auth_identity(bytes: &[u8]) -> Option<DesktopAuthIdentity> {
    let auth = serde_json::from_slice::<Value>(bytes).ok()?;
    let agent_identity = auth.get("agent_identity").and_then(Value::as_object);
    Some(DesktopAuthIdentity {
        email: agent_identity
            .and_then(|identity| identity.get("email"))
            .and_then(Value::as_str)
            .map(|value| value.to_ascii_lowercase()),
        account_id: agent_identity
            .and_then(|identity| identity.get("account_id"))
            .and_then(Value::as_str)
            .map(str::to_string),
        chatgpt_user_id: agent_identity
            .and_then(|identity| identity.get("chatgpt_user_id"))
            .and_then(Value::as_str)
            .map(str::to_string),
        workspace_key: agent_identity
            .and_then(|identity| {
                identity
                    .get("workspace_key")
                    .or_else(|| identity.get("workspace_id"))
            })
            .and_then(Value::as_str)
            .map(str::to_string),
        fingerprint: auth_fingerprint(bytes),
    })
}

fn auth_fingerprint(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("fnv64:{hash:016x}")
}

fn backup_desktop_auth(path: &Path) -> Result<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let backup = path.with_file_name(format!("auth.json.cdx-bak-{stamp}"));
    fs::copy(path, &backup)?;
    ensure_owner_only_file(&backup)?;
    Ok(Some(backup))
}

fn repair_desktop_bundled_plugins(env: &Env) -> Result<()> {
    let Some(source_root) = desktop_bundled_plugin_marketplace() else {
        return Ok(());
    };
    if !source_root.exists() {
        return Ok(());
    }
    if !desktop_bundled_plugins_need_repair(env) {
        return Ok(());
    }

    let desktop_home = desktop_home(env);
    let marketplace_dest = desktop_home
        .join(".tmp")
        .join("bundled-marketplaces")
        .join("openai-bundled");
    copy_dir_recursive(&source_root, &marketplace_dest)?;

    let cache_root = desktop_home
        .join("plugins")
        .join("cache")
        .join("openai-bundled");
    let source_plugins = source_root.join("plugins");
    if source_plugins.exists() {
        for entry in fs::read_dir(&source_plugins)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let source_plugin = entry.path();
            let manifest = source_plugin.join(".codex-plugin").join("plugin.json");
            let bytes = fs::read(&manifest)
                .with_context(|| format!("failed to read {}", manifest.display()))?;
            let json = serde_json::from_slice::<Value>(&bytes)
                .with_context(|| format!("failed to parse {}", manifest.display()))?;
            let Some(name) = json.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(version) = json.get("version").and_then(Value::as_str) else {
                continue;
            };
            copy_dir_recursive(&source_plugin, &cache_root.join(name).join(version))?;
        }
    }

    ensure_desktop_plugin_config(env)?;
    Ok(())
}

fn desktop_bundled_plugins_need_repair(env: &Env) -> bool {
    let desktop_home = desktop_home(env);
    let cache_root = desktop_home
        .join("plugins")
        .join("cache")
        .join("openai-bundled");
    if !bundled_plugin_cache_manifest_exists(&cache_root, "browser-use") {
        return true;
    }
    if !bundled_plugin_cache_manifest_exists(&cache_root, "computer-use") {
        return true;
    }
    let config = fs::read_to_string(desktop_home.join("config.toml")).unwrap_or_default();
    if DESKTOP_BUNDLED_PLUGIN_IDS.iter().any(|plugin_id| {
        !config.contains(&format!("[plugins.\"{plugin_id}\"]"))
            || !config
                .split(&format!("[plugins.\"{plugin_id}\"]"))
                .nth(1)
                .and_then(|tail| tail.split('[').next())
                .is_some_and(|section| section.contains("enabled = true"))
    }) {
        return true;
    }
    let marketplace = fs::read_to_string(
        desktop_home
            .join(".tmp")
            .join("bundled-marketplaces")
            .join("openai-bundled")
            .join(".agents")
            .join("plugins")
            .join("marketplace.json"),
    )
    .unwrap_or_default();
    !marketplace.contains("\"browser-use\"") || !marketplace.contains("\"computer-use\"")
}

fn bundled_plugin_cache_manifest_exists(cache_root: &Path, plugin: &str) -> bool {
    let Some(source_root) = desktop_bundled_plugin_marketplace() else {
        return false;
    };
    let source_manifest = source_root
        .join("plugins")
        .join(plugin)
        .join(".codex-plugin")
        .join("plugin.json");
    let Ok(bytes) = fs::read(source_manifest) else {
        return false;
    };
    let Ok(json) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    let Some(version) = json.get("version").and_then(Value::as_str) else {
        return false;
    };
    cache_root
        .join(plugin)
        .join(version)
        .join(".codex-plugin")
        .join("plugin.json")
        .exists()
}

fn copy_dir_recursive(source: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest).with_context(|| format!("failed to create {}", dest.display()))?;
    for entry in
        fs::read_dir(source).with_context(|| format!("failed to read {}", source.display()))?
    {
        let entry = entry?;
        let source_path = entry.path();
        let dest_path = dest.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_dir_recursive(&source_path, &dest_path)?;
        } else if file_type.is_file() {
            if let Some(parent) = dest_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&source_path, &dest_path).with_context(|| {
                format!(
                    "failed to copy bundled plugin file {} -> {}",
                    source_path.display(),
                    dest_path.display()
                )
            })?;
        }
    }
    Ok(())
}

fn ensure_desktop_plugin_config(env: &Env) -> Result<()> {
    let config = desktop_home(env).join("config.toml");
    let mut text = fs::read_to_string(&config).unwrap_or_default();
    for plugin_id in DESKTOP_BUNDLED_PLUGIN_IDS {
        ensure_plugin_enabled_in_toml(&mut text, plugin_id);
    }
    crate::atomic_write::atomic_write_bytes(&config, text.as_bytes())
        .with_context(|| format!("failed to write {}", config.display()))?;
    Ok(())
}

fn ensure_plugin_enabled_in_toml(text: &mut String, plugin_id: &str) {
    let header = format!("[plugins.\"{plugin_id}\"]");
    let lines = text.lines().map(str::to_string).collect::<Vec<_>>();
    let Some(start) = lines.iter().position(|line| line.trim() == header) else {
        if !text.ends_with('\n') && !text.is_empty() {
            text.push('\n');
        }
        text.push('\n');
        text.push_str(&header);
        text.push_str("\nenabled = true\n");
        return;
    };

    let mut end = lines.len();
    for (index, line) in lines.iter().enumerate().skip(start + 1) {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            end = index;
            break;
        }
    }

    let mut output = Vec::with_capacity(lines.len() + 1);
    output.extend_from_slice(&lines[..=start]);
    let mut wrote_enabled = false;
    for line in &lines[start + 1..end] {
        if line.trim_start().starts_with("enabled") {
            output.push("enabled = true".to_string());
            wrote_enabled = true;
        } else {
            output.push(line.clone());
        }
    }
    if !wrote_enabled {
        output.push("enabled = true".to_string());
    }
    output.extend_from_slice(&lines[end..]);
    *text = output.join("\n");
    text.push('\n');
}

fn clear_stale_desktop_remote_host(env: &Env) -> Result<()> {
    let path = desktop_home(env).join(".codex-global-state.json");
    let Ok(bytes) = fs::read(&path) else {
        return Ok(());
    };
    let Ok(mut state) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(());
    };
    let Some(value) = state.get("selected-remote-host-id").and_then(Value::as_str) else {
        return Ok(());
    };
    if !value.starts_with("remote-ssh-") {
        return Ok(());
    }
    if let Some(object) = state.as_object_mut() {
        object.remove("selected-remote-host-id");
    }
    let bytes = serde_json::to_vec(&state)?;
    crate::atomic_write::atomic_write_bytes(&path, &bytes)
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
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
    desktop_bundled_codex_path()
}

fn desktop_bridge_supported() -> bool {
    desktop_app_path().is_some()
}

fn desktop_app_path() -> Option<PathBuf> {
    if let Ok(path) = env::var("CDX_DESKTOP_APP")
        && !path.trim().is_empty()
    {
        return Some(PathBuf::from(path));
    }
    #[cfg(target_os = "macos")]
    {
        Some(PathBuf::from("/Applications/Codex.app"))
    }
    #[cfg(windows)]
    {
        first_existing_or_first(windows_desktop_app_candidates())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        None
    }
}

fn desktop_bundled_codex_path() -> Option<PathBuf> {
    if let Ok(path) = env::var("CDX_DESKTOP_CODEX")
        && !path.trim().is_empty()
    {
        return Some(PathBuf::from(path));
    }
    #[cfg(target_os = "macos")]
    {
        Some(PathBuf::from(
            "/Applications/Codex.app/Contents/Resources/codex",
        ))
    }
    #[cfg(windows)]
    {
        first_existing_or_first(windows_desktop_codex_candidates())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        None
    }
}

fn desktop_bundled_plugin_marketplace() -> Option<PathBuf> {
    if let Ok(path) = env::var("CDX_DESKTOP_PLUGIN_MARKETPLACE")
        && !path.trim().is_empty()
    {
        return Some(PathBuf::from(path));
    }
    #[cfg(target_os = "macos")]
    {
        Some(PathBuf::from(
            "/Applications/Codex.app/Contents/Resources/plugins/openai-bundled",
        ))
    }
    #[cfg(windows)]
    {
        first_existing_or_first(windows_desktop_plugin_marketplace_candidates())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        None
    }
}

fn desktop_app_process_needle() -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        Some("/Applications/Codex.app/Contents/MacOS/Codex")
    }
    #[cfg(windows)]
    {
        Some("codex.exe")
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        None
    }
}

fn desktop_app_server_process_needle() -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        Some("/Applications/Codex.app/Contents/Resources/codex app-server")
    }
    #[cfg(windows)]
    {
        Some("codex.exe app-server")
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        None
    }
}

#[cfg(windows)]
fn windows_desktop_app_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    paths.extend(
        windows_store_codex_app_roots()
            .into_iter()
            .map(|root| root.join("Codex.exe")),
    );
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        paths.push(
            PathBuf::from(&local_app_data)
                .join("Programs")
                .join("Codex")
                .join("Codex.exe"),
        );
        paths.push(
            PathBuf::from(&local_app_data)
                .join("OpenAI")
                .join("Codex")
                .join("Codex.exe"),
        );
        paths.push(
            PathBuf::from(&local_app_data)
                .join("Codex")
                .join("Codex.exe"),
        );
    }
    if let Ok(program_files) = env::var("ProgramFiles") {
        paths.push(PathBuf::from(program_files).join("Codex").join("Codex.exe"));
    }
    paths
}

#[cfg(windows)]
fn windows_desktop_codex_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for root in windows_store_codex_app_roots() {
        paths.push(root.join("resources").join("codex.exe"));
        paths.push(root.join("resources").join("codex"));
    }
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        let programs = PathBuf::from(&local_app_data)
            .join("Programs")
            .join("Codex")
            .join("resources");
        paths.push(programs.join("codex.exe"));
        paths.push(programs.join("codex"));
    }
    if let Some(app) = desktop_app_path()
        && let Some(root) = app.parent()
    {
        paths.push(root.join("resources").join("codex.exe"));
        paths.push(root.join("resources").join("codex"));
    }
    paths
}

#[cfg(windows)]
fn windows_desktop_plugin_marketplace_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for root in windows_store_codex_app_roots() {
        paths.push(
            root.join("resources")
                .join("plugins")
                .join("openai-bundled"),
        );
    }
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        paths.push(
            PathBuf::from(&local_app_data)
                .join("Programs")
                .join("Codex")
                .join("resources")
                .join("plugins")
                .join("openai-bundled"),
        );
    }
    if let Some(codex) = desktop_bundled_codex_path()
        && let Some(resources) = codex.parent()
    {
        paths.push(resources.join("plugins").join("openai-bundled"));
    }
    paths
}

#[cfg(windows)]
fn windows_store_codex_app_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let Some(program_files) = env::var_os("ProgramFiles") else {
        return roots;
    };
    let windows_apps = PathBuf::from(program_files).join("WindowsApps");
    let Ok(entries) = fs::read_dir(windows_apps) else {
        return roots;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("OpenAI.Codex_") {
            roots.push(entry.path().join("app"));
        }
    }
    roots.sort();
    roots.reverse();
    roots
}

#[cfg(windows)]
fn first_existing_or_first(paths: Vec<PathBuf>) -> Option<PathBuf> {
    paths
        .iter()
        .find(|path| path.exists())
        .cloned()
        .or_else(|| paths.into_iter().next())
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

fn cleanup_temp_desktop_probe_home(path: &Path) -> std::io::Result<()> {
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
    Err(first_error.unwrap_or_else(|| std::io::Error::other("cleanup retry loop did not run")))
}

#[cfg(not(windows))]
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

#[cfg(windows)]
fn matching_pids(needle: &str) -> Result<Vec<u32>> {
    let script =
        "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId)`t$($_.CommandLine)\" }";
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", script])
        .output()
        .context("failed to inspect running Windows processes")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let current_pid = std::process::id();
    let needle = needle.to_ascii_lowercase();
    let mut pids = Vec::new();
    for line in stdout.lines() {
        let Some((pid_text, command)) = line.split_once('\t') else {
            continue;
        };
        if !command.to_ascii_lowercase().contains(&needle) {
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

fn find_account<'a>(accounts: &'a [Account], key: &str) -> Option<&'a Account> {
    accounts.iter().find(|account| account.key == key)
}

fn desktop_account_state(account: &Account) -> String {
    let quarantine = account.metadata.quarantine_reason.trim();
    let lane = normalize_lane_key(&account.metadata.lane_key);
    if !quarantine.is_empty() {
        format!("quarantined:{quarantine}")
    } else if lane == "free" {
        "free".to_string()
    } else {
        "not in usable account set".to_string()
    }
}

fn format_percent(value: f64) -> String {
    if value.fract().abs() < f64::EPSILON {
        format!("{}%", value as i64)
    } else {
        format!("{value:.1}%")
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use uuid::Uuid;

    use super::{
        DesktopAuthIdentity, cleanup_temp_desktop_probe_home, ensure_plugin_enabled_in_toml,
        strong_identity_match,
    };

    fn identity(account_id: &str, user_id: &str, workspace: &str) -> DesktopAuthIdentity {
        DesktopAuthIdentity {
            account_id: Some(account_id.to_string()),
            chatgpt_user_id: Some(user_id.to_string()),
            workspace_key: Some(workspace.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn strong_identity_match_rejects_different_known_workspaces() {
        let left = identity("acct-1", "user-1", "org:alpha");
        let right = identity("acct-1", "user-1", "org:beta");

        assert!(!strong_identity_match(&left, &right));
    }

    #[test]
    fn strong_identity_match_accepts_same_workspace_account() {
        let left = identity("acct-1", "user-1", "org:alpha");
        let right = identity("acct-1", "user-1", "org:alpha");

        assert!(strong_identity_match(&left, &right));
    }

    #[test]
    fn ensure_plugin_enabled_appends_missing_plugin_section() {
        let mut toml = "model = \"gpt-5.5\"\n".to_string();

        ensure_plugin_enabled_in_toml(&mut toml, "browser-use@openai-bundled");

        assert!(toml.contains("[plugins.\"browser-use@openai-bundled\"]"));
        assert!(toml.contains("enabled = true"));
    }

    #[test]
    fn ensure_plugin_enabled_flips_existing_disabled_section() {
        let mut toml = "\
[plugins.\"browser-use@openai-bundled\"]
enabled = false

[plugins.\"computer-use@openai-bundled\"]
enabled = true
"
        .to_string();

        ensure_plugin_enabled_in_toml(&mut toml, "browser-use@openai-bundled");

        assert!(toml.contains("[plugins.\"browser-use@openai-bundled\"]\nenabled = true"));
        assert!(toml.contains("[plugins.\"computer-use@openai-bundled\"]\nenabled = true"));
        assert!(!toml.contains("enabled = false"));
    }

    #[test]
    fn cleanup_temp_desktop_probe_home_allows_missing_path() {
        let path = std::env::temp_dir().join(format!("cdx-missing-probe-{}", Uuid::new_v4()));

        cleanup_temp_desktop_probe_home(&path).expect("missing cleanup should be ok");
    }

    #[test]
    fn cleanup_temp_desktop_probe_home_removes_non_empty_tree() {
        let path = std::env::temp_dir().join(format!("cdx-probe-{}", Uuid::new_v4()));
        fs::create_dir_all(path.join("nested")).expect("create temp probe tree");
        fs::write(path.join("nested").join("auth.json"), "{}").expect("write temp probe file");

        cleanup_temp_desktop_probe_home(&path).expect("cleanup should remove tree");

        assert!(!path.exists());
    }
}
