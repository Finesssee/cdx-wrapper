use std::fs;
use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tracing::warn;

/// Global child PID for signal forwarding. When cdx-wrapper receives SIGINT/SIGTERM, the
/// signal handler forwards the signal to this PID (if non-zero).
#[cfg(unix)]
static CHILD_PID: AtomicU32 = AtomicU32::new(0);

use super::{
    Env,
    accounts::{Account, normalize_lane_key, quarantine_account, update_account_plan},
    ensure_parent,
    usage::{report_plan_type, run_app_server_usage_for_home},
};
use crate::provider_env::scrub_provider_env;
use crate::{ensure_owner_only_file, resolve_real_codex_bin};

#[derive(Debug)]
pub(crate) struct LaunchLock {
    path: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LaunchLockMetadata {
    pub pid: Option<u32>,
    pub account: Option<String>,
    pub command: Option<String>,
    pub started_at: Option<String>,
    pub real_codex: Option<String>,
}

impl LaunchLock {
    pub(crate) fn acquire(env: &Env, account: &str, command_name: &str) -> Result<Self> {
        let path = env.accounts_root.join(".lock");
        ensure_parent(&path)?;
        let mut file = match create_lock_file(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                recover_stale_lock(env, &path, command_name)?;
                create_lock_file(&path).with_context(|| lock_busy_message(&path, command_name))?
            }
            Err(err) => return Err(err).with_context(|| lock_busy_message(&path, command_name)),
        };
        let payload = serde_json::json!({
            "pid": std::process::id(),
            "account": account,
            "command": command_name,
            "started_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            "real_codex": resolve_real_codex_bin()
                .map(|path| path.display().to_string()),
        });
        file.write_all(serde_json::to_string_pretty(&payload)?.as_bytes())?;
        file.write_all(b"\n")?;
        Ok(Self { path })
    }
}

pub fn active_lock_metadata(env: &Env) -> Option<LaunchLockMetadata> {
    let path = env.accounts_root.join(".lock");
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn create_lock_file(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

fn recover_stale_lock(env: &Env, path: &Path, command_name: &str) -> Result<()> {
    let pid = lock_pid(path);
    if !pid.map(pid_is_dead).unwrap_or(false) {
        bail!("{}", lock_busy_message(path, command_name));
    }
    let recovered_dir = env.accounts_root.join(".recovered");
    fs::create_dir_all(&recovered_dir)?;
    let stamp = chrono::Utc::now()
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        .replace([':', '.'], "-");
    let recovered = recovered_dir.join(format!("lock-stale-{stamp}.json"));
    fs::rename(path, &recovered).with_context(|| {
        format!(
            "failed to move stale lock {} -> {}",
            path.display(),
            recovered.display()
        )
    })?;
    eprintln!(
        "cdx: recovered stale lock for dead pid {}",
        pid.unwrap_or_default()
    );
    Ok(())
}

fn lock_pid(path: &Path) -> Option<u32> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str::<serde_json::Value>(&text)
        .ok()?
        .get("pid")?
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
}

#[cfg(unix)]
fn pid_is_dead(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return false;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn pid_is_dead(_pid: u32) -> bool {
    false
}

fn lock_busy_message(path: &Path, command_name: &str) -> String {
    let metadata = fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<LaunchLockMetadata>(&text).ok());
    let account = metadata
        .as_ref()
        .and_then(|metadata| metadata.account.as_deref())
        .unwrap_or("unknown");
    let command = metadata
        .as_ref()
        .and_then(|metadata| metadata.command.as_deref())
        .unwrap_or("cdx");

    if matches!(command_name, "cdx" | "cdxr") && matches!(command, "cdx" | "cdxr") {
        return format!(
            "another Codex TUI is already running for account {account} via {command}; refusing to launch a second full cdx session because shared ~/.codex-cli state can drift. Use `cdx usage` for rate limits, or exit the running Codex session first. ({})",
            path.display()
        );
    }

    if matches!(command_name, "cdx" | "cdxr") {
        return format!(
            "another cdx-managed operation is already running for account {account} via {command}; wait for it to finish before launching a full Codex TUI. Use `cdx usage` for rate limits when no usage probe is already running. ({})",
            path.display()
        );
    }

    if command_name == "cdxlogin" {
        return format!(
            "cannot run cdx login while Codex is active for account {account}; exit the running Codex session first so shared auth cannot be changed underneath it. ({})",
            path.display()
        );
    }

    format!(
        "another cdx-managed Codex session is running for account {account}; shared auth switching is serialized for safety. ({})",
        path.display()
    )
}

impl Drop for LaunchLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub fn activate_account(env: &Env, account: &Account) -> Result<()> {
    ensure_parent(&env.shared_auth_file)?;
    let bytes = fs::read(&account.auth_file)
        .with_context(|| format!("failed to read auth {}", account.auth_file.display()))?;
    crate::atomic_write::atomic_write_bytes(&env.shared_auth_file, &bytes).with_context(|| {
        format!(
            "failed to activate auth {} -> {}",
            account.auth_file.display(),
            env.shared_auth_file.display()
        )
    })?;
    ensure_owner_only_file(&env.shared_auth_file)?;
    write_marker(&env.accounts_root.join(".active_account"), &account.key)?;
    write_marker(&env.accounts_root.join(".touched_account"), &account.key)?;
    Ok(())
}

pub fn run_selected_account_codex(env: &Env, account: &Account, args: &[String]) -> Result<i32> {
    run_selected_account_codex_command(env, account, args, "cdx")
}

pub fn run_selected_account_codex_command(
    env: &Env,
    account: &Account,
    args: &[String],
    command_name: &str,
) -> Result<i32> {
    let _lock = LaunchLock::acquire(env, &account.key, command_name)?;
    reconcile_active_account_auth(env)?;
    activate_account(env, account)?;
    verify_account_subscription(env, &account.key)?;
    let activated_auth = fs::read(&env.shared_auth_file).ok();
    run_codex_shared_home(env, &account.key, args, activated_auth.as_deref())
}

fn verify_account_subscription(env: &Env, account: &str) -> Result<()> {
    let report = match run_app_server_usage_for_home(&env.shared_codex_dir) {
        Ok(report) => report,
        Err(err) => {
            let message = err.to_string();
            if auth_error_is_invalidated(&message) {
                quarantine_account(env, account, "auth_expired", None)?;
            }
            return Err(anyhow!(friendly_auth_probe_error(account, &message)));
        }
    };
    let plan_type = report_plan_type(&report).ok_or_else(|| {
        anyhow!("Codex account plan was not present in app-server account/rate-limit data")
    })?;
    let lane_key = normalize_lane_key(&plan_type);
    if lane_key == "free" {
        quarantine_account(env, account, "subscription_inactive", Some(&plan_type))?;
        bail!(
            "account {account} no longer has an active Codex subscription; quarantined and not launched"
        );
    }
    if lane_key.is_empty() || lane_key == "unknown" {
        bail!("Codex account plan is unknown ({plan_type}); refusing to launch account {account}");
    }
    update_account_plan(env, account, &plan_type, &lane_key)?;
    Ok(())
}

pub(crate) fn friendly_auth_probe_error(account: &str, error: &str) -> String {
    if auth_error_is_invalidated(error) {
        format!(
            "saved CLI auth for account {account} is invalid or revoked; run `cdx login` to refresh it"
        )
    } else {
        format!("failed to verify Codex account subscription before launch: {error}")
    }
}

pub fn auth_error_is_invalidated(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("token_invalidated")
        || error.contains("token has been invalidated")
        || error.contains("authentication token")
        || error.contains("401 unauthorized")
        || error.contains("unauthorized")
}

pub(crate) fn reconcile_active_account_auth(env: &Env) -> Result<()> {
    let active_account = match fs::read_to_string(env.accounts_root.join(".active_account")) {
        Ok(value) => value.trim().to_string(),
        Err(_) => return Ok(()),
    };
    if active_account.is_empty() {
        return Ok(());
    }
    let account_auth_file = account_auth_file(env, &active_account);
    if !env.shared_auth_file.exists() || !account_auth_file.exists() {
        return Ok(());
    }
    let shared_bytes = fs::read(&env.shared_auth_file)?;
    let account_bytes = fs::read(&account_auth_file)?;
    if shared_bytes == account_bytes {
        return Ok(());
    }
    match (
        auth_identity_from_bytes(&shared_bytes),
        auth_identity_from_bytes(&account_bytes),
    ) {
        (Some(shared_identity), Some(account_identity)) if shared_identity == account_identity => {
            crate::atomic_write::atomic_write_bytes(&account_auth_file, &shared_bytes)?;
            ensure_owner_only_file(&account_auth_file)?;
        }
        (Some(_), Some(_)) => {
            recover_auth_bytes(env, &shared_bytes)?;
        }
        _ => {}
    }
    Ok(())
}

fn run_codex_shared_home(
    env: &Env,
    account: &str,
    args: &[String],
    activated_auth: Option<&[u8]>,
) -> Result<i32> {
    let mut command = codex_command_with_home(env, account, args, None)?;
    let mut child = command.spawn()?;
    let pid = child.id();

    #[cfg(unix)]
    CHILD_PID.store(pid, Ordering::SeqCst);
    install_signal_forwarding();

    let timeout = max_session_duration();
    let started = Instant::now();

    loop {
        if let Some(status) = child.try_wait()? {
            #[cfg(unix)]
            CHILD_PID.store(0, Ordering::SeqCst);
            persist_shared_runtime_auth(env, account, activated_auth)?;
            return Ok(status.code().unwrap_or(1));
        }

        if let Some(max_dur) = timeout
            && started.elapsed() >= max_dur
        {
            warn!(
                timeout_secs = max_dur.as_secs(),
                pid = pid,
                "CDX_MAX_SESSION_SECONDS reached — terminating child process"
            );
            terminate_child(&mut child, Duration::from_secs(5));
            #[cfg(unix)]
            CHILD_PID.store(0, Ordering::SeqCst);
            persist_shared_runtime_auth(env, account, activated_auth)?;
            return Ok(124);
        }

        std::thread::sleep(Duration::from_millis(300));
    }
}

fn persist_shared_runtime_auth(
    env: &Env,
    account: &str,
    activated_auth: Option<&[u8]>,
) -> Result<()> {
    if !env.shared_auth_file.exists() {
        return Ok(());
    }
    let shared_bytes = fs::read(&env.shared_auth_file)?;
    let account_auth_file = account_auth_file(env, account);
    if !account_auth_file.exists() {
        recover_auth_bytes(env, &shared_bytes)?;
        return Ok(());
    }
    let account_bytes = fs::read(&account_auth_file)?;
    match (
        auth_identity_from_bytes(&shared_bytes),
        auth_identity_from_bytes(&account_bytes),
    ) {
        (Some(shared_identity), Some(account_identity))
            if shared_identity == account_identity && shared_bytes != account_bytes =>
        {
            crate::atomic_write::atomic_write_bytes(&account_auth_file, &shared_bytes)?;
            ensure_owner_only_file(&account_auth_file)?;
        }
        (Some(_), Some(_)) => {
            recover_auth_bytes(env, &shared_bytes)?;
        }
        (None, None)
            if activated_auth.is_some_and(|activated| activated == account_bytes)
                && shared_bytes != account_bytes =>
        {
            crate::atomic_write::atomic_write_bytes(&account_auth_file, &shared_bytes)?;
            ensure_owner_only_file(&account_auth_file)?;
        }
        _ => {}
    }
    Ok(())
}

fn auth_identity_from_bytes(bytes: &[u8]) -> Option<String> {
    serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .and_then(|auth| extract_auth_identity(&auth))
}

fn recover_auth_bytes(env: &Env, bytes: &[u8]) -> Result<()> {
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let path = env
        .accounts_root
        .join(".recovered")
        .join(format!("auth-{stamp}-{}.json", std::process::id()));
    crate::atomic_write::atomic_write_bytes(&path, bytes)?;
    ensure_owner_only_file(&path)?;
    Ok(())
}

/// Install signal handlers that forward SIGINT and SIGTERM to the child process stored in
/// [`CHILD_PID`].  No-op on non-Unix platforms.
#[cfg(unix)]
fn install_signal_forwarding() {
    unsafe {
        for sig in [libc::SIGINT, libc::SIGTERM] {
            libc::signal(
                sig,
                forward_signal_to_child as *const () as libc::sighandler_t,
            );
        }
    }
}

#[cfg(unix)]
extern "C" fn forward_signal_to_child(sig: libc::c_int) {
    let pid = CHILD_PID.load(Ordering::SeqCst);
    if pid != 0 {
        unsafe {
            libc::kill(pid as libc::pid_t, sig);
        }
    }
}

#[cfg(not(unix))]
fn install_signal_forwarding() {}

/// Parse `CDX_MAX_SESSION_SECONDS` from the environment.  Returns `None` when unset or zero.
fn max_session_duration() -> Option<Duration> {
    std::env::var("CDX_MAX_SESSION_SECONDS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&secs| secs > 0)
        .map(Duration::from_secs)
}

/// Terminate a child process: send SIGTERM, wait up to `grace` for exit, then SIGKILL.
#[cfg(unix)]
fn terminate_child(child: &mut std::process::Child, grace: Duration) {
    let pid = child.id();
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // Grace period expired — force kill.
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(not(unix))]
fn terminate_child(child: &mut std::process::Child, _grace: Duration) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Extract a stable identity string from a parsed auth.json payload.
///
/// Checks, in priority order:
/// 1. `tokens.account_id` — the most direct identity field
/// 2. `tokens.id_token` — a JWT whose payload may contain `sub` or `email`
///    (we extract the base64-url payload portion without verifying the signature)
/// 3. `chatgpt_user_id` at the root of the token claims embedded in `id_token`
///
/// Returns `None` when the payload contains no recognizable identity field.
fn extract_auth_identity(auth: &serde_json::Value) -> Option<String> {
    if let Some(agent_identity) = auth.get("agent_identity") {
        for key in ["account_id", "chatgpt_user_id", "email"] {
            if let Some(value) = agent_identity
                .get(key)
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                let value = value.trim();
                if key == "email" {
                    return Some(value.to_ascii_lowercase());
                }
                return Some(value.to_string());
            }
        }
    }

    // 1. tokens.account_id
    if let Some(account_id) = auth
        .get("tokens")
        .and_then(|t| t.get("account_id"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return Some(account_id.trim().to_string());
    }

    // 2. tokens.id_token — decode the JWT payload (no signature verification needed)
    if let Some(id_token) = auth
        .get("tokens")
        .and_then(|t| t.get("id_token"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        // A JWT has the form "header.payload.sig"; we only need the middle segment.
        if let Some(claims) = decode_jwt_claims_part(id_token) {
            // Prefer "sub" as the stable user identifier.
            if let Some(sub) = claims
                .get("sub")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                return Some(sub.trim().to_string());
            }
            // Fall back to chatgpt_user_id embedded in the token.
            if let Some(uid) = claims
                .get("chatgpt_user_id")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                return Some(uid.trim().to_string());
            }
            // Fall back to email.
            if let Some(email) = claims
                .get("email")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                return Some(email.trim().to_ascii_lowercase());
            }
        }
    }

    if let Some(api_key) = auth
        .get("OPENAI_API_KEY")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return Some(format!("api-key:{}", api_key.trim()));
    }

    None
}

/// Decode the payload segment of a JWT without verifying the signature.
///
/// Returns `None` if the token is not in `header.payload.sig` form or the payload
/// cannot be base64-decoded / parsed as JSON.
fn decode_jwt_claims_part(token: &str) -> Option<serde_json::Value> {
    let parts: Vec<&str> = token.splitn(3, '.').collect();
    if parts.len() < 2 {
        return None;
    }
    let payload_b64 = parts[1];
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(payload_b64))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(test)]
fn codex_command(env: &Env, account: &str, args: &[String]) -> Result<Command> {
    codex_command_with_home(env, account, args, None)
}

fn codex_command_with_home(
    env: &Env,
    account: &str,
    args: &[String],
    codex_home: Option<&Path>,
) -> Result<Command> {
    let real_codex = resolve_real_codex_bin();
    let codex = real_codex
        .clone()
        .or_else(|| which::which("codex").ok())
        .context("failed to locate codex")?;
    let _ = reconcile_stale_models_cache(env, account, &codex);
    let launch_args = with_required_config_overrides(args);
    let mut command = Command::new(codex);
    scrub_provider_env(&mut command);
    command
        .env_remove("CODEX_HOME")
        .env_remove("CDX_ACCOUNT_KEY")
        .env_remove("CDX_LAUNCHED_AT");
    command.env("CODEX_HOME", codex_home.unwrap_or(&env.shared_codex_dir));
    if let Some(real_codex) = real_codex {
        command.env("REAL_CODEX_BIN", real_codex);
    }
    command
        .env("HOME", &env.base_home)
        .env("CDX_ACCOUNT_KEY", account)
        .env(
            "CDX_LAUNCHED_AT",
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        )
        .args(&launch_args);
    Ok(command)
}

fn account_auth_file(env: &Env, account: &str) -> PathBuf {
    env.accounts_root
        .join(account)
        .join(".codex")
        .join("auth.json")
}

#[derive(Deserialize)]
struct ModelsCacheVersion {
    client_version: Option<String>,
}

fn reconcile_stale_models_cache(env: &Env, account: &str, codex_bin: &Path) -> Result<()> {
    let Some(installed_version) = installed_codex_version(codex_bin) else {
        return Ok(());
    };

    let mut candidates = vec![env.base_home.join(".codex").join("models_cache.json")];
    candidates.push(
        env.accounts_root
            .join(account)
            .join(".codex")
            .join("models_cache.json"),
    );

    for cache_path in candidates {
        let _ = reconcile_stale_models_cache_file(&cache_path, &installed_version);
    }
    Ok(())
}

fn installed_codex_version(codex_bin: &Path) -> Option<String> {
    let output = Command::new(codex_bin).arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_codex_version(&String::from_utf8(output.stdout).ok()?)
}

fn parse_codex_version(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|token| token.chars().next().is_some_and(|ch| ch.is_ascii_digit()))
        .map(str::to_string)
}

fn reconcile_stale_models_cache_file(cache_path: &Path, installed_version: &str) -> Result<()> {
    let Some(cached_version) = read_models_cache_version(cache_path)? else {
        return Ok(());
    };
    if cached_version == installed_version {
        return Ok(());
    }

    move_stale_models_cache(cache_path, &cached_version, installed_version)?;
    Ok(())
}

fn read_models_cache_version(cache_path: &Path) -> Result<Option<String>> {
    if !cache_path.exists() {
        return Ok(None);
    }
    let contents = fs::read_to_string(cache_path)
        .with_context(|| format!("failed to read models cache {}", cache_path.display()))?;
    let parsed: ModelsCacheVersion = serde_json::from_str(&contents)
        .with_context(|| format!("failed to parse models cache {}", cache_path.display()))?;
    Ok(parsed.client_version)
}

fn move_stale_models_cache(
    cache_path: &Path,
    cached_version: &str,
    installed_version: &str,
) -> Result<PathBuf> {
    let parent = cache_path
        .parent()
        .with_context(|| format!("models cache has no parent: {}", cache_path.display()))?;
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let sanitized_cached = sanitize_version_for_filename(cached_version);
    let sanitized_installed = sanitize_version_for_filename(installed_version);
    let mut backup_path = parent.join(format!(
        "models_cache.json.bak-version-mismatch-{sanitized_cached}-to-{sanitized_installed}-{stamp}"
    ));
    let mut suffix = 1usize;
    while backup_path.exists() {
        backup_path = parent.join(format!(
            "models_cache.json.bak-version-mismatch-{sanitized_cached}-to-{sanitized_installed}-{stamp}-{suffix}"
        ));
        suffix += 1;
    }
    fs::rename(cache_path, &backup_path).with_context(|| {
        format!(
            "failed to move stale models cache {} -> {}",
            cache_path.display(),
            backup_path.display()
        )
    })?;
    Ok(backup_path)
}

fn sanitize_version_for_filename(version: &str) -> String {
    version
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn with_required_config_overrides(args: &[String]) -> Vec<String> {
    let args = without_config_override(args, "cli_auth_credentials_store=");
    let args = without_config_override(&args, "service_tier=");
    let args = without_config_override(&args, "features.fast_mode=");
    let args = without_config_override(&args, "notice.fast_default_opt_out=");
    let args = without_config_override(&args, "model=");
    let args = without_config_override(&args, "model_reasoning_effort=");
    let args = without_fast_model_args(&args);
    let mut launch_args = Vec::new();
    if !has_config_override(&args, "check_for_update_on_startup=") {
        launch_args.push("-c".to_string());
        launch_args.push("check_for_update_on_startup=false".to_string());
    }
    launch_args.push("-c".to_string());
    launch_args.push("model=\"gpt-5.5\"".to_string());
    launch_args.push("-c".to_string());
    launch_args.push("model_reasoning_effort=\"medium\"".to_string());
    launch_args.push("-c".to_string());
    launch_args.push("service_tier=\"flex\"".to_string());
    launch_args.push("-c".to_string());
    launch_args.push("features.fast_mode=false".to_string());
    launch_args.push("-c".to_string());
    launch_args.push("notice.fast_default_opt_out=true".to_string());
    launch_args.push("-c".to_string());
    launch_args.push("cli_auth_credentials_store=\"file\"".to_string());
    launch_args.extend(args);
    launch_args
}

fn without_config_override(args: &[String], prefix: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--" {
            out.extend_from_slice(&args[index..]);
            break;
        }
        if let Some(value) = arg.strip_prefix("--config=") {
            if !value.trim_start().starts_with(prefix) {
                out.push(arg.clone());
            }
            index += 1;
            continue;
        }
        if arg == "-c" || arg == "--config" {
            if let Some(value) = args.get(index + 1) {
                if !value.trim_start().starts_with(prefix) {
                    out.push(arg.clone());
                    out.push(value.clone());
                }
                index += 2;
                continue;
            }
        }
        out.push(arg.clone());
        index += 1;
    }
    out
}

fn without_fast_model_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--" {
            out.extend_from_slice(&args[index..]);
            break;
        }
        if let Some(value) = arg.strip_prefix("--model=") {
            if !is_fast_model_value(value) {
                out.push(arg.clone());
            }
            index += 1;
            continue;
        }
        if arg == "--model" || arg == "-m" {
            if let Some(value) = args.get(index + 1) {
                if !is_fast_model_value(value) {
                    out.push(arg.clone());
                    out.push(value.clone());
                }
                index += 2;
                continue;
            }
        }
        out.push(arg.clone());
        index += 1;
    }
    out
}

fn is_fast_model_value(value: &str) -> bool {
    let normalized = value.trim().trim_matches('"').trim_matches('\'');
    normalized
        .rsplit('/')
        .next()
        .unwrap_or(normalized)
        .ends_with("-fast")
}

fn has_config_override(args: &[String], prefix: &str) -> bool {
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--" {
            break;
        }
        let next = args.get(index + 1);
        if let Some(value) = config_override_value(arg, next) {
            if value.trim_start().starts_with(prefix) {
                return true;
            }
        }
        index += if arg == "-c" || arg == "--config" {
            2
        } else {
            1
        };
    }
    false
}

fn config_override_value<'a>(arg: &'a str, next: Option<&'a String>) -> Option<&'a str> {
    if let Some(value) = arg.strip_prefix("--config=") {
        return Some(value);
    }
    if arg == "-c" || arg == "--config" {
        return next.map(|value| value.as_str());
    }
    None
}

fn write_marker(path: &Path, value: &str) -> Result<()> {
    ensure_parent(path)?;
    crate::atomic_write::atomic_write_bytes(path, format!("{value}\n").as_bytes())
        .with_context(|| format!("failed to write marker {}", path.display()))
}

pub fn native_codex_exists() -> bool {
    resolve_real_codex_bin().is_some() || which::which("codex").is_ok()
}

pub fn ensure_shared_codex(env: &Env) -> Result<()> {
    fs::create_dir_all(&env.shared_codex_dir)
        .with_context(|| format!("failed to create {}", env.shared_codex_dir.display()))?;
    link_desktop_context_file(env, "config.toml")?;
    link_desktop_context_file(env, "AGENTS.md")?;
    link_desktop_context_file(env, "skills")?;
    link_desktop_plugin_cache(env, "openai-bundled")?;
    Ok(())
}

fn link_desktop_context_file(env: &Env, name: &str) -> Result<()> {
    let source = env.base_home.join(".codex").join(name);
    let dest = env.shared_codex_dir.join(name);
    if !source.exists() || dest.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&source, &dest).with_context(|| {
            format!(
                "failed to link CLI Codex context {} -> {}",
                dest.display(),
                source.display()
            )
        })?;
    }
    #[cfg(not(unix))]
    {
        copy_path_recursive(&source, &dest).with_context(|| {
            format!(
                "failed to copy CLI Codex context {} -> {}",
                source.display(),
                dest.display()
            )
        })?;
    }
    Ok(())
}

fn link_desktop_plugin_cache(env: &Env, marketplace: &str) -> Result<()> {
    let source = env
        .base_home
        .join(".codex")
        .join("plugins")
        .join("cache")
        .join(marketplace);
    let dest = env
        .shared_codex_dir
        .join("plugins")
        .join("cache")
        .join(marketplace);
    if !source.exists() || dest.exists() {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create CLI plugin cache directory {}",
                parent.display()
            )
        })?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&source, &dest).with_context(|| {
            format!(
                "failed to link CLI plugin cache {} -> {}",
                dest.display(),
                source.display()
            )
        })?;
    }
    #[cfg(not(unix))]
    {
        copy_path_recursive(&source, &dest).with_context(|| {
            format!(
                "failed to copy CLI plugin cache {} -> {}",
                source.display(),
                dest.display()
            )
        })?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn copy_path_recursive(source: &Path, dest: &Path) -> Result<()> {
    if source.is_file() {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(source, dest)?;
        return Ok(());
    }
    if !source.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let source_path = entry.path();
        let dest_path = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_path_recursive(&source_path, &dest_path)?;
        } else {
            if let Some(parent) = dest_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&source_path, &dest_path)?;
        }
    }
    Ok(())
}

pub fn error_exit<T>(message: impl Into<String>) -> Result<T> {
    Err(anyhow!(message.into()))
}

#[allow(dead_code)]
fn _assert_path(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_env(name: &str) -> Env {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdx-v2-launch-{name}-{nonce}"));
        Env {
            base_home: base.clone(),
            accounts_root: base.join(".codex-accounts"),
            shared_codex_dir: base.join(".codex-cli"),
            shared_auth_file: base.join(".codex-cli/auth.json"),
            session_index_file: base.join(".codex-cli/session_index.jsonl"),
        }
    }

    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        crate::TEST_ENV_LOCK.lock().expect("env lock")
    }

    fn restore_env(key: &str, value: Option<std::ffi::OsString>) {
        match value {
            Some(value) => unsafe {
                std::env::set_var(key, value);
            },
            None => unsafe {
                std::env::remove_var(key);
            },
        }
    }

    fn test_account(env: &Env, key: &str, auth: &str) -> Account {
        let root = env.accounts_root.join(key);
        let auth_file = root.join(".codex").join("auth.json");
        std::fs::create_dir_all(auth_file.parent().expect("auth parent")).expect("mkdir auth");
        std::fs::write(&auth_file, auth).expect("write auth");
        Account {
            key: key.to_string(),
            root,
            auth_file,
            metadata: super::super::accounts::AccountMetadata::default(),
        }
    }

    #[cfg(unix)]
    fn write_executable(path: &Path, content: &str) {
        std::fs::create_dir_all(path.parent().expect("executable parent")).expect("mkdir");
        std::fs::write(path, content).expect("write executable");
        let mut perms = std::fs::metadata(path)
            .expect("stat executable")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).expect("chmod executable");
    }

    fn paid_app_server_probe_branch(plan: &str) -> String {
        format!(
            r#"if [ "${{*#*app-server}}" != "$*" ]; then
  while IFS= read -r line; do
    case "$line" in
      *'"method":"initialize"'*) printf '%s\n' '{{"id":1,"result":{{}}}}' ;;
      *'"method":"account/read"'*) printf '%s\n' '{{"id":2,"result":{{"account":{{"type":"chatgpt","email":"demo@example.com","planType":"{plan}"}}}}}}' ;;
      *'"method":"account/rateLimits/read"'*) printf '%s\n' '{{"id":3,"result":{{"rateLimitsByLimitId":{{"codex":{{"limitId":"codex","planType":"{plan}","primary":{{"usedPercent":10,"windowDurationMins":300,"resetsAt":1775167629}}}}}}}}}}' ;;
    esac
  done
  exit 0
fi
"#
        )
    }

    #[test]
    #[cfg(unix)]
    fn launch_lock_recovers_stale_dead_pid_lock() {
        let env = test_env("stale-lock");
        std::fs::create_dir_all(&env.accounts_root).expect("mkdir accounts");
        let lock_path = env.accounts_root.join(".lock");
        std::fs::write(
            &lock_path,
            serde_json::json!({
                "pid": 999999,
                "account": "old",
                "command": "cdx",
            })
            .to_string(),
        )
        .expect("write stale lock");

        let lock = LaunchLock::acquire(&env, "alice", "cdxusage").expect("recover stale lock");

        assert!(lock_path.exists());
        assert!(
            std::fs::read_dir(env.accounts_root.join(".recovered"))
                .expect("recovered dir")
                .any(|entry| entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .starts_with("lock-stale-"))
        );
        drop(lock);
        assert!(!lock_path.exists());
    }

    #[test]
    #[cfg(unix)]
    fn launch_lock_refuses_live_pid_lock() {
        let env = test_env("live-lock");
        std::fs::create_dir_all(&env.accounts_root).expect("mkdir accounts");
        std::fs::write(
            env.accounts_root.join(".lock"),
            serde_json::json!({
                "pid": std::process::id(),
                "account": "active",
                "command": "cdx",
            })
            .to_string(),
        )
        .expect("write live lock");

        let err = LaunchLock::acquire(&env, "alice", "cdxusage").expect_err("live lock fails");

        assert!(
            err.to_string()
                .contains("another cdx-managed Codex session")
        );
    }

    #[test]
    #[cfg(unix)]
    fn launch_lock_explains_second_tui_guard() {
        let env = test_env("live-tui-lock");
        std::fs::create_dir_all(&env.accounts_root).expect("mkdir accounts");
        std::fs::write(
            env.accounts_root.join(".lock"),
            serde_json::json!({
                "pid": std::process::id(),
                "account": "truongnamphong8",
                "command": "cdx",
            })
            .to_string(),
        )
        .expect("write live lock");

        let err = LaunchLock::acquire(&env, "truongnamphong8", "cdx")
            .expect_err("second tui launch fails");
        let message = err.to_string();

        assert!(message.contains("another Codex TUI is already running"));
        assert!(message.contains("Use `cdx usage` for rate limits"));
        assert!(message.contains("truongnamphong8"));
    }

    #[test]
    #[cfg(unix)]
    fn launch_lock_explains_login_guard() {
        let env = test_env("live-login-lock");
        std::fs::create_dir_all(&env.accounts_root).expect("mkdir accounts");
        std::fs::write(
            env.accounts_root.join(".lock"),
            serde_json::json!({
                "pid": std::process::id(),
                "account": "truongnamphong8",
                "command": "cdx",
            })
            .to_string(),
        )
        .expect("write live lock");

        let err = LaunchLock::acquire(&env, "truongnamphong8", "cdxlogin")
            .expect_err("login while live tui fails");
        let message = err.to_string();

        assert!(message.contains("cannot run cdx login while Codex is active"));
        assert!(message.contains("shared auth cannot be changed underneath it"));
    }

    #[test]
    fn codex_command_uses_cli_home_without_touching_desktop_home() {
        let _guard = env_guard();
        let env = test_env("shared-home-command");
        let fake_bin = env.base_home.join("bin").join("codex-real");
        std::fs::create_dir_all(fake_bin.parent().expect("parent")).expect("mkdir");
        std::fs::write(&fake_bin, "#!/bin/sh\nexit 0\n").expect("write fake bin");
        #[cfg(unix)]
        {
            let mut perms = std::fs::metadata(&fake_bin).expect("stat").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_bin, perms).expect("chmod");
        }
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_bin);
            std::env::set_var("CODEX_HOME", env.base_home.join("ambient-codex-home"));
        }
        let command = codex_command(&env, "demo--team", &["--help".to_string()]).expect("command");
        unsafe {
            std::env::remove_var("REAL_CODEX_BIN");
            std::env::remove_var("CODEX_HOME");
        }
        let vars = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();

        assert_eq!(
            vars.get("HOME").and_then(Option::as_ref),
            Some(&env.base_home.display().to_string())
        );
        assert_eq!(
            vars.get("CODEX_HOME"),
            Some(&Some(env.shared_codex_dir.display().to_string())),
            "normal launch must force wrapper CLI CODEX_HOME"
        );
        assert_eq!(
            vars.get("CDX_ACCOUNT_KEY").and_then(Option::as_ref),
            Some(&"demo--team".to_string())
        );
        assert!(vars.contains_key("CDX_LAUNCHED_AT"));
    }

    #[test]
    fn codex_command_forces_file_auth_override() {
        let _guard = env_guard();
        let env = test_env("file-auth-override");
        let fake_bin = env.base_home.join("bin").join("codex-real");
        std::fs::create_dir_all(fake_bin.parent().expect("parent")).expect("mkdir");
        std::fs::write(&fake_bin, "#!/bin/sh\nexit 0\n").expect("write fake bin");
        #[cfg(unix)]
        {
            let mut perms = std::fs::metadata(&fake_bin).expect("stat").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_bin, perms).expect("chmod");
        }
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_bin);
        }
        let command = codex_command(
            &env,
            "demo--team",
            &[
                "-c".to_string(),
                "cli_auth_credentials_store=\"keyring\"".to_string(),
                "-c".to_string(),
                "model=\"gpt-5.5-fast\"".to_string(),
                "--config=service_tier=\"fast\"".to_string(),
                "--config".to_string(),
                "features.fast_mode=true".to_string(),
                "--config".to_string(),
                "notice.fast_default_opt_out=false".to_string(),
                "--model".to_string(),
                "gpt-5.5-fast".to_string(),
                "resume".to_string(),
            ],
        )
        .expect("command");
        unsafe {
            std::env::remove_var("REAL_CODEX_BIN");
        }
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        assert!(args.contains(&"cli_auth_credentials_store=\"file\"".to_string()));
        assert!(args.contains(&"model=\"gpt-5.5\"".to_string()));
        assert!(args.contains(&"model_reasoning_effort=\"medium\"".to_string()));
        assert!(args.contains(&"service_tier=\"flex\"".to_string()));
        assert!(args.contains(&"features.fast_mode=false".to_string()));
        assert!(args.contains(&"notice.fast_default_opt_out=true".to_string()));
        assert!(!args.contains(&"cli_auth_credentials_store=\"keyring\"".to_string()));
        assert!(!args.contains(&"model=\"gpt-5.5-fast\"".to_string()));
        assert!(!args.contains(&"gpt-5.5-fast".to_string()));
        assert!(!args.contains(&"service_tier=\"fast\"".to_string()));
        assert!(!args.contains(&"features.fast_mode=true".to_string()));
        assert!(!args.contains(&"notice.fast_default_opt_out=false".to_string()));
    }

    #[test]
    #[cfg(unix)]
    fn native_codex_exists_uses_real_codex_override_without_path_entry() {
        let _guard = env_guard();
        let env = test_env("native-codex-exists");
        let fake_bin = env.base_home.join("bin").join("codex-real");
        write_executable(&fake_bin, "#!/bin/sh\nexit 0\n");

        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_bin);
            std::env::set_var("PATH", "/usr/bin:/bin");
        }
        let exists = native_codex_exists();
        unsafe {
            std::env::remove_var("REAL_CODEX_BIN");
            std::env::remove_var("PATH");
        }

        assert!(
            exists,
            "expected REAL_CODEX_BIN override to count as native Codex"
        );
    }

    #[test]
    #[cfg(unix)]
    fn ensure_shared_codex_creates_cli_home_and_links_non_auth_context() {
        let env = test_env("ensure-cli-home");
        let desktop_codex = env.base_home.join(".codex");
        std::fs::create_dir_all(desktop_codex.join("skills")).expect("mkdir desktop skills");
        std::fs::create_dir_all(
            desktop_codex
                .join("plugins")
                .join("cache")
                .join("openai-bundled"),
        )
        .expect("mkdir desktop bundled plugins");
        std::fs::write(desktop_codex.join("config.toml"), "model = \"gpt-5.5\"\n")
            .expect("write config");
        std::fs::write(desktop_codex.join("AGENTS.md"), "# rules\n").expect("write agents");

        ensure_shared_codex(&env).expect("ensure cli home");

        assert!(env.shared_codex_dir.exists());
        assert!(env.shared_codex_dir.join("config.toml").exists());
        assert!(env.shared_codex_dir.join("AGENTS.md").exists());
        assert!(env.shared_codex_dir.join("skills").exists());
        assert!(
            env.shared_codex_dir
                .join("plugins")
                .join("cache")
                .join("openai-bundled")
                .exists()
        );
        assert!(
            !env.shared_codex_dir.join("auth.json").exists(),
            "context linking must not copy desktop auth"
        );
    }

    #[test]
    fn reconcile_stale_models_cache_file_moves_mismatched_cache() {
        let env = test_env("stale-cache-move");
        let cache_path = env.base_home.join(".codex").join("models_cache.json");
        std::fs::create_dir_all(cache_path.parent().expect("cache parent")).expect("mkdir");
        std::fs::write(&cache_path, r#"{"client_version":"0.118.0","models":[]}"#)
            .expect("write cache");

        reconcile_stale_models_cache_file(&cache_path, "0.121.0").expect("reconcile");

        assert!(!cache_path.exists(), "stale cache should be moved");
        let backups = std::fs::read_dir(cache_path.parent().expect("cache parent"))
            .expect("read cache dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("models_cache.json.bak-version-mismatch-"))
            })
            .collect::<Vec<_>>();
        assert_eq!(backups.len(), 1, "expected exactly one moved backup");
    }

    #[test]
    fn reconcile_stale_models_cache_file_keeps_matching_cache() {
        let env = test_env("matching-cache-keep");
        let cache_path = env.base_home.join(".codex").join("models_cache.json");
        std::fs::create_dir_all(cache_path.parent().expect("cache parent")).expect("mkdir");
        std::fs::write(&cache_path, r#"{"client_version":"0.121.0","models":[]}"#)
            .expect("write cache");

        reconcile_stale_models_cache_file(&cache_path, "0.121.0").expect("reconcile");

        assert!(cache_path.exists(), "matching cache should stay in place");
    }

    #[test]
    #[cfg(unix)]
    fn run_selected_account_uses_shared_home_and_forces_file_auth() {
        let _guard = env_guard();
        let env = test_env("run-selected-shared-home");
        let account = test_account(
            &env,
            "demo--team",
            "{\"agent_identity\":{\"account_id\":\"acct-demo\"},\"tokens\":{\"refresh_token\":\"old\"}}\n",
        );
        let capture = env.base_home.join("capture.json");
        let fake_codex = env.base_home.join("fake-bin").join("codex");
        let fake_codex_script = format!(
            "#!/bin/sh\nset -eu\n{}if [ \"${{CODEX_HOME:-}}\" = \"\" ]; then\n  echo missing-CODEX_HOME >&2\n  exit 42\nfi\ncase \" $* \" in\n  *' cli_auth_credentials_store=\"file\" '*) ;;\n  *) echo missing-file-auth >&2; exit 43 ;;\nesac\nprintf '{{\"argv\":%s,\"home\":\"%s\",\"codex_home\":\"%s\",\"account\":\"%s\"}}\\n' \"$(printf '%s\\n' \"$*\" | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read().strip()))')\" \"$HOME\" \"$CODEX_HOME\" \"$CDX_ACCOUNT_KEY\" > {}\nprintf '%s\\n' '{{\"agent_identity\":{{\"account_id\":\"acct-demo\"}},\"tokens\":{{\"refresh_token\":\"new\"}}}}' > \"$CODEX_HOME/auth.json\"\n",
            paid_app_server_probe_branch("team"),
            capture.display()
        );
        write_executable(&fake_codex, &fake_codex_script);

        let original_real_codex_bin = std::env::var_os("REAL_CODEX_BIN");
        let original_codex_home = std::env::var_os("CODEX_HOME");
        let original_openai_api_key = std::env::var_os("OPENAI_API_KEY");
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
            std::env::set_var("CODEX_HOME", env.base_home.join("ambient-codex-home"));
            std::env::set_var("OPENAI_API_KEY", "must-be-scrubbed");
        }
        let result = run_selected_account_codex(
            &env,
            &account,
            &[
                "-c".to_string(),
                "cli_auth_credentials_store=\"keyring\"".to_string(),
                "--version".to_string(),
            ],
        );
        restore_env("REAL_CODEX_BIN", original_real_codex_bin);
        restore_env("CODEX_HOME", original_codex_home);
        restore_env("OPENAI_API_KEY", original_openai_api_key);

        assert_eq!(result.expect("run selected account"), 0);
        assert_eq!(
            std::fs::read_to_string(&account.auth_file).expect("read account auth"),
            "{\"agent_identity\":{\"account_id\":\"acct-demo\"},\"tokens\":{\"refresh_token\":\"new\"}}\n",
            "shared auth refresh must be written back to selected account"
        );
        assert!(
            !env.base_home.join(".codex/auth.json").exists(),
            "normal selected-account launch must not touch desktop ~/.codex/auth.json"
        );
        let captured = std::fs::read_to_string(capture).expect("read fake codex capture");
        assert!(captured.contains("cli_auth_credentials_store=\\\"file\\\""));
        assert!(!captured.contains("keyring"));
        assert!(captured.contains(&format!(
            "\"codex_home\":\"{}\"",
            env.shared_codex_dir.display()
        )));
        assert!(captured.contains("\"account\":\"demo--team\""));
    }

    #[test]
    #[cfg(unix)]
    fn run_selected_account_recovers_mismatched_shared_auth() {
        let _guard = env_guard();
        let env = test_env("run-selected-recover-mismatch");
        let account = test_account(
            &env,
            "demo--team",
            "{\"agent_identity\":{\"account_id\":\"acct-demo\"},\"tokens\":{\"refresh_token\":\"old\"}}\n",
        );
        let fake_codex = env.base_home.join("fake-bin").join("codex");
        let fake_codex_script = format!(
            "#!/bin/sh\nset -eu\n{}printf '%s\n' '{{\"agent_identity\":{{\"account_id\":\"acct-other\"}},\"tokens\":{{\"refresh_token\":\"wrong\"}}}}' > \"$CODEX_HOME/auth.json\"\n",
            paid_app_server_probe_branch("team")
        );
        write_executable(&fake_codex, &fake_codex_script);

        let original_real_codex_bin = std::env::var_os("REAL_CODEX_BIN");
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
        }
        let result = run_selected_account_codex(&env, &account, &["run".to_string()]);
        restore_env("REAL_CODEX_BIN", original_real_codex_bin);

        assert_eq!(result.expect("run selected account"), 0);
        assert_eq!(
            std::fs::read_to_string(&account.auth_file).expect("read account auth"),
            "{\"agent_identity\":{\"account_id\":\"acct-demo\"},\"tokens\":{\"refresh_token\":\"old\"}}\n",
            "mismatched auth must not overwrite selected account"
        );
        let recovered = std::fs::read_dir(env.accounts_root.join(".recovered"))
            .expect("read recovered dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        assert_eq!(recovered.len(), 1, "expected one recovered auth file");
        assert!(
            std::fs::read_to_string(&recovered[0])
                .expect("read recovered auth")
                .contains("acct-other")
        );
    }

    #[test]
    #[cfg(unix)]
    fn run_selected_account_quarantines_free_plan_before_child_launch() {
        let _guard = env_guard();
        let env = test_env("run-selected-free-quarantine");
        let account = test_account(
            &env,
            "demo--team",
            "{\"agent_identity\":{\"account_id\":\"acct-demo\"},\"tokens\":{\"refresh_token\":\"old\"}}\n",
        );
        std::fs::write(
            env.accounts_root.join("demo--team/.codex-account.json"),
            r#"{"label":"demo--team","lane_key":"team","auth_source":"fresh_login"}"#,
        )
        .expect("write metadata");
        let child_marker = env.base_home.join("child-ran");
        let fake_codex = env.base_home.join("fake-bin").join("codex");
        let fake_codex_script = format!(
            "#!/bin/sh\nset -eu\n{}touch {}\n",
            paid_app_server_probe_branch("free"),
            child_marker.display()
        );
        write_executable(&fake_codex, &fake_codex_script);

        let original_real_codex_bin = std::env::var_os("REAL_CODEX_BIN");
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
        }
        let result = run_selected_account_codex(&env, &account, &["run".to_string()]);
        restore_env("REAL_CODEX_BIN", original_real_codex_bin);

        let error = result
            .expect_err("free plan should block launch")
            .to_string();
        assert!(error.contains("no longer has an active Codex subscription"));
        assert!(
            !child_marker.exists(),
            "Codex child must not launch after free-plan quarantine"
        );
        let metadata =
            std::fs::read_to_string(env.accounts_root.join("demo--team/.codex-account.json"))
                .expect("read metadata");
        assert!(metadata.contains(r#""quarantine_reason": "subscription_inactive""#));
        assert!(metadata.contains(r#""lane_key": "free""#));
        assert!(!env.accounts_root.join(".lock").exists());
    }

    #[test]
    #[cfg(unix)]
    fn run_selected_account_terminates_child_on_session_timeout() {
        let _guard = env_guard();
        let env = test_env("run-selected-timeout");
        let account = test_account(
            &env,
            "demo--team",
            "{\"agent_identity\":{\"account_id\":\"acct-demo\"},\"tokens\":{\"refresh_token\":\"old\"}}\n",
        );
        let fake_codex = env.base_home.join("fake-bin").join("codex");
        let fake_codex_script = format!(
            "#!/bin/sh\n{}if [ \"${{1:-}}\" = \"--version\" ]; then\n  printf '%s\\n' 'codex-cli 0.121.0'\n  exit 0\nfi\nexec sleep 120\n",
            paid_app_server_probe_branch("team")
        );
        write_executable(&fake_codex, &fake_codex_script);

        let original_real_codex_bin = std::env::var_os("REAL_CODEX_BIN");
        let original_timeout = std::env::var_os("CDX_MAX_SESSION_SECONDS");
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
            std::env::set_var("CDX_MAX_SESSION_SECONDS", "1");
        }
        let start = Instant::now();
        let result = run_selected_account_codex(&env, &account, &["run".to_string()]);
        let elapsed = start.elapsed();
        restore_env("REAL_CODEX_BIN", original_real_codex_bin);
        restore_env("CDX_MAX_SESSION_SECONDS", original_timeout);

        assert_eq!(result.expect("run selected account"), 124);
        assert!(
            elapsed < Duration::from_secs(15),
            "timed out run took too long: {elapsed:?}"
        );
    }

    #[test]
    #[cfg(unix)]
    fn activate_account_mirrors_auth_with_private_permissions() {
        let env = test_env("activate-account-private-auth");
        let account = test_account(
            &env,
            "demo--team",
            "{\"tokens\":{\"refresh_token\":\"secret\"}}\n",
        );

        activate_account(&env, &account).expect("activate account");

        let mode = std::fs::metadata(&env.shared_auth_file)
            .expect("stat shared auth")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(
            std::fs::read_to_string(env.accounts_root.join(".active_account"))
                .expect("read active marker")
                .trim(),
            "demo--team"
        );
        assert_eq!(
            std::fs::read_to_string(env.accounts_root.join(".touched_account"))
                .expect("read touched marker")
                .trim(),
            "demo--team"
        );
    }
}
