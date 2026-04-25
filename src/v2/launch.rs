use std::fs;
use std::io;
use std::io::Write;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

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
    accounts::Account,
    ensure_parent,
    process_usage::{register_process, unregister_process},
    selector::{record_routing_exit_code, record_routing_launch},
    sessions::try_pin_recent_session_for_account,
};
use crate::provider_env::scrub_provider_env;
use crate::{ensure_owner_only_file, resolve_real_codex_bin};

const MANAGED_CODEX_HOME_DIR: &str = ".codex-cdx";
#[cfg(test)]
const MANAGED_SKILLS_DIR: &str = "skills";
#[cfg(test)]
const EXCLUDED_MANAGED_SKILL_ENTRIES: &[&str] = &[
    "_revert_backups",
    "tlq5l-charisma-on-command",
    "tlq5l-hormozi",
];

#[derive(Debug)]
pub(crate) struct LaunchLock {
    path: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct LaunchLockMetadata {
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

pub(crate) fn active_lock_metadata(env: &Env) -> Option<LaunchLockMetadata> {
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
            "another Codex TUI is already running for account {account} via {command}; refusing to launch a second full cdx session because shared ~/.codex state can drift. Use `cdx usage` for rate limits, or exit the running Codex session first. ({})",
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
    let activated_auth = fs::read(&env.shared_auth_file).ok();
    run_codex_shared_home(env, &account.key, args, activated_auth.as_deref())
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

pub fn run_codex(
    env: &Env,
    account: &str,
    args: &[String],
    before_marker: Option<(String, String)>,
    explicit_session_id: Option<&str>,
) -> Result<i32> {
    let codex_home = resolve_launch_codex_home(env, account)?;
    // RC5: Detect stale shared state at the effective CODEX_HOME parent level and warn.
    // Use the parent of the resolved codex_home (or the default managed root when there is no
    // managed home) so that overrides via CDX_RESPECT_CODEX_HOME or CDX_CODEX_HOME are also
    // checked against their own parent directory.
    let codex_home_parent = codex_home
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| env.base_home.join(MANAGED_CODEX_HOME_DIR));
    let stale = detect_stale_shared_state(&codex_home_parent);
    for diag in &stale {
        warn!(
            path = %diag.path.display(),
            "stale shared codex state detected: old-layout file/directory exists at the \
             CODEX_HOME parent level rather than under an account sub-directory. \
             Consider removing or migrating: {}",
            diag.path.display()
        );
    }
    let mut command = codex_command_with_home(env, account, args, codex_home.as_deref())?;
    let mut child = command.spawn()?;
    let pid = child.id();

    // Register child PID for signal forwarding before any other work.
    #[cfg(unix)]
    CHILD_PID.store(pid, Ordering::SeqCst);
    install_signal_forwarding();

    register_process(env, account, pid)?;
    let _ = record_routing_launch(env, account);

    let allow_session_pin = should_track_session_activity(args);
    let mut pinned = !allow_session_pin || explicit_session_id.is_some();
    if allow_session_pin && explicit_session_id.is_some() {
        let _ = try_pin_recent_session_for_account(
            env,
            account,
            before_marker.clone(),
            explicit_session_id,
        )?;
    }

    let timeout = max_session_duration();
    let started = Instant::now();

    loop {
        if let Some(status) = child.try_wait()? {
            #[cfg(unix)]
            CHILD_PID.store(0, Ordering::SeqCst);
            unregister_process(env, pid)?;
            persist_runtime_auth(env, account, codex_home.as_deref())?;
            let _ = record_routing_exit_code(env, account, status.code());
            return Ok(status.code().unwrap_or(1));
        }

        // Check session timeout.
        if let Some(max_dur) = timeout {
            if started.elapsed() >= max_dur {
                warn!(
                    timeout_secs = max_dur.as_secs(),
                    pid = pid,
                    "CDX_MAX_SESSION_SECONDS reached — terminating child process"
                );
                terminate_child(&mut child, Duration::from_secs(5));
                #[cfg(unix)]
                CHILD_PID.store(0, Ordering::SeqCst);
                unregister_process(env, pid)?;
                persist_runtime_auth(env, account, codex_home.as_deref())?;
                let _ = record_routing_exit_code(env, account, Some(124));
                return Ok(124);
            }
        }

        if !pinned {
            pinned = try_pin_recent_session_for_account(env, account, before_marker.clone(), None)?;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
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

pub fn persist_runtime_auth(env: &Env, account: &str, codex_home: Option<&Path>) -> Result<()> {
    // Guard: if a managed runtime home is provided, it must be scoped to this account.
    // A mismatch would mean we are about to write refreshed auth to the wrong account snapshot.
    if let Some(home) = codex_home {
        if !home.components().any(|c| c.as_os_str() == account) {
            anyhow::bail!(
                "persist_runtime_auth: runtime home {:?} does not contain account key '{}' — \
                 possible cross-account writeback; aborting to protect account data",
                home,
                account
            );
        }
    }

    let runtime_auth_file = codex_home
        .map(|home| home.join("auth.json"))
        .unwrap_or_else(|| env.shared_auth_file.clone());
    if !path_exists_or_link(&runtime_auth_file)? {
        return Ok(());
    }
    if !runtime_auth_file.exists() {
        return Ok(());
    }

    // Read runtime auth bytes ONCE to avoid TOCTOU races: the same bytes are used for the
    // identity guard below AND for the subsequent atomic writes.
    let runtime_bytes = match fs::read(&runtime_auth_file) {
        Ok(bytes) => bytes,
        Err(_) => return Ok(()),
    };

    // Identity guard: decode the runtime auth and compare against the account snapshot auth.
    // If both have a recognizable identity field and they differ, refuse the writeback to
    // prevent cross-account token bleed.
    let account_auth_file = account_auth_file(env, account);
    if let Ok(runtime_auth_json) = serde_json::from_slice::<serde_json::Value>(&runtime_bytes) {
        if let Some(runtime_identity) = extract_auth_identity(&runtime_auth_json) {
            // Only compare when the account snapshot already has a recorded identity.
            if let Ok(snapshot_bytes) = fs::read(&account_auth_file) {
                if let Ok(snapshot_auth_json) =
                    serde_json::from_slice::<serde_json::Value>(&snapshot_bytes)
                {
                    if let Some(snapshot_identity) = extract_auth_identity(&snapshot_auth_json) {
                        if runtime_identity != snapshot_identity {
                            anyhow::bail!(
                                "persist_runtime_auth: identity mismatch — runtime auth has \
                                 identity '{}' but account '{}' snapshot has identity '{}'; \
                                 refusing writeback to prevent cross-account token bleed",
                                runtime_identity,
                                account,
                                snapshot_identity
                            );
                        }
                    }
                }
            }
        }
    }

    // Write runtime auth to account snapshot (atomic, using pre-read bytes).
    ensure_parent(&account_auth_file)?;
    if !paths_resolve_same(&runtime_auth_file, &account_auth_file) {
        let dst_bytes = fs::read(&account_auth_file).unwrap_or_default();
        if runtime_bytes != dst_bytes {
            crate::atomic_write::atomic_write_bytes(&account_auth_file, &runtime_bytes)
                .with_context(|| {
                    format!(
                        "failed to persist auth {} -> {}",
                        runtime_auth_file.display(),
                        account_auth_file.display()
                    )
                })?;
        }
    }
    ensure_owner_only_file(&account_auth_file)?;

    // Sync account snapshot to shared auth file (atomic, using pre-read bytes).
    ensure_parent(&env.shared_auth_file)?;
    if !paths_resolve_same(&account_auth_file, &env.shared_auth_file) {
        let dst_bytes = fs::read(&env.shared_auth_file).unwrap_or_default();
        if runtime_bytes != dst_bytes {
            crate::atomic_write::atomic_write_bytes(&env.shared_auth_file, &runtime_bytes)
                .with_context(|| {
                    format!(
                        "failed to sync auth {} -> {}",
                        account_auth_file.display(),
                        env.shared_auth_file.display()
                    )
                })?;
        }
    }
    ensure_owner_only_file(&env.shared_auth_file)?;
    Ok(())
}

#[cfg(test)]
fn codex_command(env: &Env, account: &str, args: &[String]) -> Result<Command> {
    let codex_home = resolve_launch_codex_home(env, account)?;
    codex_command_with_home(env, account, args, codex_home.as_deref())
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
    if let Some(codex_home) = codex_home {
        command.env("CODEX_HOME", codex_home);
    }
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

pub fn resolve_launch_codex_home(_env: &Env, account: &str) -> Result<Option<PathBuf>> {
    if env_flag_enabled("CDX_RESPECT_CODEX_HOME")
        && let Some(explicit) = nonempty_env_path("CODEX_HOME")?
    {
        // Guard: explicit CODEX_HOME overrides must also be account-scoped to prevent
        // cross-account state bleed when CDX_RESPECT_CODEX_HOME=1 is set.
        if !explicit.components().any(|c| c.as_os_str() == account) {
            bail!(
                "CODEX_HOME path {:?} is not account-scoped: it does not contain the account key \
                 '{}' as a path component. Launch aborted to prevent cross-account state bleed.",
                explicit,
                account
            );
        }
        return Ok(Some(explicit));
    }
    Ok(None)
}

#[cfg(test)]
fn ensure_managed_codex_home(env: &Env, account: &str, managed_home: &Path) -> Result<()> {
    fs::create_dir_all(managed_home).with_context(|| {
        format!(
            "failed to create managed codex home {}",
            managed_home.display()
        )
    })?;

    for file_name in [
        "config.toml",
        "AGENTS.md",
        "models_cache.json",
        "version.json",
        ".personality_migration",
    ] {
        ensure_optional_link(
            &env.shared_codex_dir.join(file_name),
            &managed_home.join(file_name),
        )?;
    }
    replace_with_link(
        &account_auth_file(env, account),
        &managed_home.join("auth.json"),
    )?;

    ensure_account_local_file(&managed_home.join("history.jsonl"))?;
    ensure_optional_link(
        &env.shared_codex_dir.join("session_index.jsonl"),
        &managed_home.join("session_index.jsonl"),
    )?;
    ensure_optional_link(
        &env.shared_codex_dir.join("state_5.sqlite"),
        &managed_home.join("state_5.sqlite"),
    )?;
    ensure_optional_link(
        &env.shared_codex_dir.join("sessions"),
        &managed_home.join("sessions"),
    )?;
    fs::create_dir_all(managed_home.join("shell_snapshots"))?;
    fs::create_dir_all(managed_home.join("sqlite"))?;
    fs::create_dir_all(managed_home.join("cache"))?;
    fs::create_dir_all(managed_home.join("log"))?;
    fs::create_dir_all(managed_home.join("tmp"))?;
    fs::create_dir_all(managed_home.join(".tmp"))?;
    fs::create_dir_all(managed_home.join("memories"))?;
    fs::create_dir_all(managed_home.join("rules"))?;
    fs::create_dir_all(managed_home.join("vendor_imports"))?;
    sync_managed_skills(
        &env.shared_codex_dir.join(MANAGED_SKILLS_DIR),
        &managed_home.join(MANAGED_SKILLS_DIR),
    )?;
    Ok(())
}

fn account_auth_file(env: &Env, account: &str) -> PathBuf {
    env.accounts_root
        .join(account)
        .join(".codex")
        .join("auth.json")
}

#[cfg(test)]
fn ensure_account_local_file(path: &Path) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        fs::remove_file(path)
            .with_context(|| format!("failed to remove shared link {}", path.display()))?;
    }
    ensure_parent(path)?;
    if !path.exists() {
        fs::write(path, b"")
            .with_context(|| format!("failed to create local runtime file {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
fn sync_managed_skills(shared_skills_dir: &Path, managed_skills_dir: &Path) -> Result<()> {
    fs::create_dir_all(managed_skills_dir).with_context(|| {
        format!(
            "failed to create managed skills dir {}",
            managed_skills_dir.display()
        )
    })?;

    let mut allowed_entries = std::collections::BTreeSet::new();
    if !shared_skills_dir.exists() {
        return Ok(());
    }

    for entry in fs::read_dir(shared_skills_dir)
        .with_context(|| format!("failed to read skills dir {}", shared_skills_dir.display()))?
    {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if is_excluded_managed_skill_entry(&name) {
            continue;
        }
        allowed_entries.insert(name.to_string());
        replace_with_link(&entry.path(), &managed_skills_dir.join(name.as_ref()))?;
    }

    for entry in fs::read_dir(managed_skills_dir).with_context(|| {
        format!(
            "failed to read managed skills dir {}",
            managed_skills_dir.display()
        )
    })? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy().to_string();
        if !allowed_entries.contains(&name) {
            remove_existing_path(&entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
fn is_excluded_managed_skill_entry(name: &str) -> bool {
    EXCLUDED_MANAGED_SKILL_ENTRIES.contains(&name)
}

#[cfg(test)]
fn ensure_optional_link(shared: &Path, target: &Path) -> Result<()> {
    if !path_exists_or_link(shared)? {
        return Ok(());
    }
    replace_with_link(shared, target)
}

#[cfg(test)]
fn replace_with_link(shared: &Path, target: &Path) -> Result<()> {
    if let Ok(existing) = fs::read_link(target)
        && existing == shared
    {
        return Ok(());
    }
    remove_existing_path(target)?;
    ensure_parent(target)?;
    symlink_path(shared, target)?;
    Ok(())
}

fn path_exists_or_link(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("failed to stat {}", path.display())),
    }
}

#[cfg(test)]
fn remove_existing_path(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || meta.is_file() {
                fs::remove_file(path)
                    .with_context(|| format!("failed to remove {}", path.display()))?;
            } else {
                fs::remove_dir_all(path)
                    .with_context(|| format!("failed to remove {}", path.display()))?;
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("failed to stat {}", path.display())),
    }
}

fn paths_resolve_same(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn nonempty_env_path(name: &str) -> Result<Option<PathBuf>> {
    let Some(value) = std::env::var_os(name) else {
        return Ok(None);
    };
    if value.is_empty() {
        return Ok(None);
    }
    let path = PathBuf::from(value);
    if path
        .components()
        .any(|component| matches!(component, Component::CurDir))
    {
        return Ok(Some(path));
    }
    Ok(Some(path.canonicalize().unwrap_or(path)))
}

fn env_flag_enabled(name: &str) -> bool {
    std::env::var(name).ok().is_some_and(|value| {
        !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no" | "off"
        )
    })
}

#[cfg(unix)]
#[cfg(test)]
fn symlink_path(src: &Path, dst: &Path) -> Result<()> {
    std::os::unix::fs::symlink(src, dst)
        .with_context(|| format!("failed to symlink {} -> {}", dst.display(), src.display()))
}

#[cfg(windows)]
#[cfg(test)]
fn symlink_path(src: &Path, dst: &Path) -> Result<()> {
    let result = if src.is_dir() {
        std::os::windows::fs::symlink_dir(src, dst)
    } else {
        std::os::windows::fs::symlink_file(src, dst)
    };
    result.with_context(|| format!("failed to symlink {} -> {}", dst.display(), src.display()))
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
    let mut launch_args = Vec::new();
    if !has_config_override(&args, "check_for_update_on_startup=") {
        launch_args.push("-c".to_string());
        launch_args.push("check_for_update_on_startup=false".to_string());
    }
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

pub fn should_track_session_activity(args: &[String]) -> bool {
    !args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--help" | "-h" | "help" | "--version" | "-V" | "version"
        )
    })
}

fn write_marker(path: &Path, value: &str) -> Result<()> {
    ensure_parent(path)?;
    crate::atomic_write::atomic_write_bytes(path, format!("{value}\n").as_bytes())
        .with_context(|| format!("failed to write marker {}", path.display()))
}

/// Old-layout sentinel filenames/dirnames that indicate stale shared `.codex-cdx/` state.
/// In the old layout these lived directly at the root of `~/.codex-cdx/` rather than under
/// an account sub-directory (e.g. `~/.codex-cdx/<account>/`).
const STALE_SHARED_STATE_SENTINELS: &[&str] = &[
    "session_index.jsonl",
    "state_5.sqlite",
    "sessions",
    "sqlite",
    "history.jsonl",
];

/// Diagnostic describing a stale shared-state file or directory found at the CODEX_HOME parent
/// level (i.e. the old flat layout).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleSharedStateDiagnostic {
    /// The path of the old-layout sentinel file or directory.
    pub path: PathBuf,
}

/// Check `codex_home_parent` (the directory that contains per-account `CODEX_HOME` sub-dirs)
/// for old-layout sentinel files left over from before account-scoped homes were introduced.
///
/// Returns one [`StaleSharedStateDiagnostic`] per sentinel that exists directly inside
/// `codex_home_parent`.  Returns an empty `Vec` when the layout is clean.
pub fn detect_stale_shared_state(codex_home_parent: &Path) -> Vec<StaleSharedStateDiagnostic> {
    let mut found = Vec::new();
    for sentinel in STALE_SHARED_STATE_SENTINELS {
        let candidate = codex_home_parent.join(sentinel);
        match fs::symlink_metadata(&candidate) {
            Ok(_) => found.push(StaleSharedStateDiagnostic { path: candidate }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            // Ignore permission errors or other transient I/O problems; stale-state detection
            // is best-effort and must never break the launch path.
            Err(_) => {}
        }
    }
    found
}

pub fn native_codex_exists() -> bool {
    resolve_real_codex_bin().is_some() || which::which("codex").is_ok()
}

pub fn ensure_shared_codex(env: &Env) -> Result<()> {
    if !env.shared_codex_dir.exists() {
        bail!(
            "shared codex dir missing: {}",
            env.shared_codex_dir.display()
        );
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
    fn launch_lock_explains_non_tui_operation_guard() {
        let env = test_env("live-usage-lock");
        std::fs::create_dir_all(&env.accounts_root).expect("mkdir accounts");
        std::fs::write(
            env.accounts_root.join(".lock"),
            serde_json::json!({
                "pid": std::process::id(),
                "account": "truongnamphong8",
                "command": "cdxusage",
            })
            .to_string(),
        )
        .expect("write live lock");

        let err = LaunchLock::acquire(&env, "truongnamphong8", "cdx")
            .expect_err("full tui launch waits for usage operation");
        let message = err.to_string();

        assert!(message.contains("another cdx-managed operation is already running"));
        assert!(message.contains("via cdxusage"));
        assert!(message.contains("before launching a full Codex TUI"));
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

    #[test]
    fn codex_command_uses_home_without_overriding_real_home() {
        let _guard = env_guard();
        let env = test_env("real-home");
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
        let args = vec!["--help".to_string()];
        let command = codex_command(&env, "demo--team", &args).expect("command");
        unsafe {
            std::env::remove_var("REAL_CODEX_BIN");
        }
        let vars = command
            .get_envs()
            .filter_map(|(key, value)| {
                value.map(|v| {
                    (
                        key.to_string_lossy().into_owned(),
                        v.to_string_lossy().into_owned(),
                    )
                })
            })
            .collect::<std::collections::BTreeMap<_, _>>();

        assert_eq!(vars.get("HOME"), Some(&env.base_home.display().to_string()));
        assert!(!vars.contains_key("REAL_HOME"));
        assert_eq!(vars.get("CDX_ACCOUNT_KEY"), Some(&"demo--team".to_string()));
        assert!(vars.contains_key("CDX_LAUNCHED_AT"));
    }

    #[test]
    fn resolve_launch_codex_home_defaults_to_shared_home() {
        let _guard = env_guard();
        let env = test_env("shared-home");
        let account_auth = env.accounts_root.join("demo--team/.codex/auth.json");
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        std::fs::write(&account_auth, "{\"tokens\":{}}\n").expect("write auth");

        let managed_home = resolve_launch_codex_home(&env, "demo--team").expect("resolve");

        assert_eq!(managed_home, None, "normal launch must not set CODEX_HOME");
    }

    #[test]
    fn resolve_launch_codex_home_ignores_ambient_codex_home_by_default() {
        let _guard = env_guard();
        let env = test_env("ignore-ambient-codex-home");
        let account_auth = env.accounts_root.join("demo--team/.codex/auth.json");
        let ambient_home = env.base_home.join("ambient-home");
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        std::fs::write(&account_auth, "{\"tokens\":{}}\n").expect("write auth");

        unsafe {
            std::env::set_var("CODEX_HOME", &ambient_home);
        }
        let managed_home = resolve_launch_codex_home(&env, "demo--team").expect("resolve");
        unsafe {
            std::env::remove_var("CODEX_HOME");
        }

        assert_eq!(
            managed_home, None,
            "ambient CODEX_HOME must be ignored by default"
        );
    }

    #[test]
    fn resolve_launch_codex_home_can_respect_explicit_account_scoped_codex_home_when_requested() {
        let _guard = env_guard();
        let env = test_env("respect-explicit-codex-home");
        let account_auth = env.accounts_root.join("demo--team/.codex/auth.json");
        // Explicit override must contain the account key as a path component.
        let explicit_home = env.base_home.join("override").join("demo--team");
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        std::fs::write(&account_auth, "{\"tokens\":{}}\n").expect("write auth");

        unsafe {
            std::env::set_var("CODEX_HOME", &explicit_home);
            std::env::set_var("CDX_RESPECT_CODEX_HOME", "1");
        }
        let resolved_home = resolve_launch_codex_home(&env, "demo--team")
            .expect("resolve")
            .expect("home");
        unsafe {
            std::env::remove_var("CODEX_HOME");
            std::env::remove_var("CDX_RESPECT_CODEX_HOME");
        }

        assert_eq!(resolved_home, explicit_home);
    }

    /// CDX_RESPECT_CODEX_HOME path also validates account-scope: a flat/non-account-scoped
    /// explicit CODEX_HOME must be rejected even when the override flag is set.
    #[test]
    fn resolve_launch_codex_home_rejects_non_account_scoped_explicit_override() {
        let _guard = env_guard();
        let env = test_env("reject-flat-explicit-codex-home");
        let account_auth = env.accounts_root.join("demo--team/.codex/auth.json");
        // A flat path that does NOT contain the account key.
        let flat_explicit_home = env.base_home.join("shared-override-home");
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        std::fs::write(&account_auth, "{\"tokens\":{}}\n").expect("write auth");

        unsafe {
            std::env::set_var("CODEX_HOME", &flat_explicit_home);
            std::env::set_var("CDX_RESPECT_CODEX_HOME", "1");
        }
        let result = resolve_launch_codex_home(&env, "demo--team");
        unsafe {
            std::env::remove_var("CODEX_HOME");
            std::env::remove_var("CDX_RESPECT_CODEX_HOME");
        }

        assert!(
            result.is_err(),
            "explicit override without account key must be rejected; got: {result:?}"
        );
        let err_msg = format!("{:?}", result.unwrap_err());
        assert!(
            err_msg.contains("demo--team"),
            "error should mention the account key; got: {err_msg}"
        );
    }

    /// Stale-state detection uses the effective CODEX_HOME parent, not the default managed root.
    /// When CDX_RESPECT_CODEX_HOME=1 with an account-scoped path, old-layout files at the
    /// override path's parent directory should be detected.
    #[test]
    #[cfg(unix)]
    #[ignore = "legacy managed CODEX_HOME test; active cdx/cdxr launch no longer sets CODEX_HOME"]
    fn run_codex_detects_stale_state_at_override_codex_home_parent() {
        let _guard = env_guard();
        let env = test_env("stale-detect-override-parent");
        let account = "demo--team";
        let account_auth = account_auth_file(&env, account);
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        std::fs::create_dir_all(&env.shared_codex_dir).expect("create shared codex dir");
        std::fs::write(&account_auth, "{\"tokens\":{}}\n").expect("write auth");

        // Override root that contains the account key as a path component.
        let override_root = env.base_home.join("custom-root");
        let override_home = override_root.join(account);
        std::fs::create_dir_all(&override_home).expect("mkdir override home");

        // Place a stale sentinel at the override *root* (the parent of the override home).
        let stale_sentinel = override_root.join("session_index.jsonl");
        std::fs::write(&stale_sentinel, "stale\n").expect("write stale sentinel");

        // Place stale sentinels also at the default managed root to verify that the override
        // parent is scanned, not the default managed root.
        let default_managed_root = env.base_home.join(MANAGED_CODEX_HOME_DIR);
        std::fs::create_dir_all(&default_managed_root).expect("mkdir default managed root");

        // Confirm detect_stale_shared_state finds the override-root sentinel.
        let diagnostics = detect_stale_shared_state(&override_root);
        assert!(
            diagnostics.iter().any(|d| d.path == stale_sentinel),
            "stale sentinel at override parent must be detected; got: {diagnostics:?}"
        );

        // Confirm detect_stale_shared_state does NOT find anything at the default managed root
        // (because we did not put sentinels there).
        let default_diagnostics = detect_stale_shared_state(&default_managed_root);
        assert!(
            default_diagnostics.is_empty(),
            "default managed root should be clean; got: {default_diagnostics:?}"
        );
    }

    #[test]
    #[ignore = "legacy managed CODEX_HOME test; shared ~/.codex is now the runtime state"]
    fn managed_codex_home_links_shared_config_but_keeps_runtime_state_local() {
        let _guard = env_guard();
        let env = test_env("managed-home-layout");
        let account_auth = env.accounts_root.join("demo--team/.codex/auth.json");
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        std::fs::write(&account_auth, "{\"tokens\":{}}\n").expect("write auth");
        std::fs::create_dir_all(&env.shared_codex_dir).expect("create shared codex");
        std::fs::write(
            env.shared_codex_dir.join("config.toml"),
            "model = 'gpt-5'\n",
        )
        .expect("write config");
        std::fs::create_dir_all(env.shared_codex_dir.join("sessions"))
            .expect("create shared sessions");
        std::fs::write(env.shared_codex_dir.join("session_index.jsonl"), "")
            .expect("write session_index");

        let managed_home = resolve_launch_codex_home(&env, "demo--team")
            .expect("resolve")
            .expect("home");

        assert_eq!(
            std::fs::read_link(managed_home.join("auth.json")).expect("auth link"),
            account_auth
        );
        assert_eq!(
            std::fs::read_link(managed_home.join("config.toml")).expect("config link"),
            env.shared_codex_dir.join("config.toml")
        );
        let history_meta =
            std::fs::symlink_metadata(managed_home.join("history.jsonl")).expect("history meta");
        assert!(
            !history_meta.file_type().is_symlink(),
            "history should stay local to the selected account"
        );
        let sessions_meta =
            std::fs::symlink_metadata(managed_home.join("sessions")).expect("sessions meta");
        assert!(
            sessions_meta.file_type().is_symlink(),
            "sessions dir should be a symlink to the shared sessions dir"
        );
        assert_eq!(
            std::fs::read_link(managed_home.join("sessions")).expect("sessions link"),
            env.shared_codex_dir.join("sessions")
        );
        // session_index.jsonl should be symlinked to shared
        assert_eq!(
            std::fs::read_link(managed_home.join("session_index.jsonl"))
                .expect("session_index link"),
            env.shared_codex_dir.join("session_index.jsonl")
        );
    }

    #[test]
    #[ignore = "legacy managed CODEX_HOME test; shared ~/.codex is now the runtime state"]
    fn managed_codex_home_self_heals_stale_real_files() {
        let _guard = env_guard();
        let env = test_env("self-heal-stale");
        let account = "demo--team";
        let account_auth = env.accounts_root.join("demo--team/.codex/auth.json");
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        std::fs::write(&account_auth, "{\"tokens\":{}}\n").expect("write auth");

        // Create shared files that should be the symlink targets.
        std::fs::create_dir_all(&env.shared_codex_dir).expect("create shared codex");
        std::fs::write(
            env.shared_codex_dir.join("session_index.jsonl"),
            "shared-session-index\n",
        )
        .expect("write shared session_index");
        std::fs::write(
            env.shared_codex_dir.join("state_5.sqlite"),
            "shared-state-5\n",
        )
        .expect("write shared state_5");
        let shared_sessions = env.shared_codex_dir.join("sessions");
        std::fs::create_dir_all(&shared_sessions).expect("create shared sessions");
        std::fs::write(shared_sessions.join("shared-file.jsonl"), "data\n")
            .expect("write shared session file");

        // Resolve the managed home path (this also creates it and sets up links).
        let managed_home = resolve_launch_codex_home(&env, account)
            .expect("resolve")
            .expect("home");

        // Now clobber the symlinks with STALE real files/dirs to simulate staleness.
        std::fs::remove_file(managed_home.join("session_index.jsonl")).ok();
        std::fs::write(managed_home.join("session_index.jsonl"), "").expect("stale session_index");

        std::fs::remove_file(managed_home.join("state_5.sqlite")).ok();
        std::fs::write(managed_home.join("state_5.sqlite"), "").expect("stale state_5");

        // Replace sessions symlink with a real directory.
        std::fs::remove_file(managed_home.join("sessions")).ok();
        std::fs::remove_dir_all(managed_home.join("sessions")).ok();
        let stale_sessions = managed_home.join("sessions");
        std::fs::create_dir_all(&stale_sessions).expect("stale sessions dir");
        std::fs::write(stale_sessions.join("stale-file.jsonl"), "old\n")
            .expect("stale session file");

        // Self-heal: should replace real files/dirs with symlinks.
        ensure_managed_codex_home(&env, account, &managed_home).expect("ensure_managed_codex_home");

        // All three should now be symlinks pointing to the shared copies.
        assert_eq!(
            std::fs::read_link(managed_home.join("session_index.jsonl"))
                .expect("session_index link"),
            env.shared_codex_dir.join("session_index.jsonl"),
        );
        assert_eq!(
            std::fs::read_link(managed_home.join("state_5.sqlite")).expect("state_5 link"),
            env.shared_codex_dir.join("state_5.sqlite"),
        );
        assert_eq!(
            std::fs::read_link(managed_home.join("sessions")).expect("sessions link"),
            env.shared_codex_dir.join("sessions"),
        );
    }

    #[test]
    #[cfg(unix)]
    #[ignore = "legacy managed CODEX_HOME test; shared sessions are no longer staged into per-account homes"]
    fn run_codex_stages_explicit_resume_session_into_managed_home() {
        let _guard = env_guard();
        let env = test_env("stage-explicit-resume-session");
        let account_root = env.accounts_root.join("demo--team");
        let auth_file = account_root.join(".codex").join("auth.json");
        let shared_session_file = env.shared_codex_dir.join(
            "sessions/2026/04/05/rollout-2026-04-05T01-05-50-019d59ac-3124-7f81-8d98-892eb3306a0a.jsonl",
        );
        let session_id = "019d59ac-3124-7f81-8d98-892eb3306a0a";

        std::fs::create_dir_all(auth_file.parent().expect("auth parent")).expect("mkdir");
        std::fs::create_dir_all(shared_session_file.parent().expect("session parent"))
            .expect("mkdir");
        std::fs::create_dir_all(&env.shared_codex_dir).expect("shared codex dir");
        std::fs::write(&auth_file, "{\"tokens\":{\"refresh_token\":\"old\"}}\n")
            .expect("write auth");
        std::fs::write(
            &shared_session_file,
            format!("{{\"payload\":{{\"id\":\"{session_id}\",\"cwd\":\"/tmp/demo\"}}}}\n"),
        )
        .expect("write shared session");
        std::fs::write(
            &env.session_index_file,
            format!(
                "{{\"id\":\"{session_id}\",\"thread_name\":\"demo\",\"updated_at\":\"2026-04-05T01:05:50Z\"}}\n"
            ),
        )
        .expect("write session index");

        let fake_bin_dir = env.base_home.join("fake-bin");
        std::fs::create_dir_all(&fake_bin_dir).expect("create fake bin dir");
        let fake_codex = fake_bin_dir.join("codex");
        std::fs::write(
            &fake_codex,
            format!(
                "#!/bin/sh\nset -eu\nif [ \"${{1:-}}\" = \"--version\" ]; then\n  printf '%s\\n' 'codex-cli 0.121.0'\n  exit 0\nfi\nSESSION_PATH=\"$CODEX_HOME/sessions/2026/04/05/rollout-2026-04-05T01-05-50-{session_id}.jsonl\"\n[ -f \"$SESSION_PATH\" ]\ngrep -q '{session_id}' \"$CODEX_HOME/session_index.jsonl\"\n"
            ),
        )
        .expect("write fake codex");
        let mut perms = std::fs::metadata(&fake_codex)
            .expect("stat fake codex")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_codex, perms).expect("chmod fake codex");

        let original_real_codex_bin = std::env::var_os("REAL_CODEX_BIN");
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
        }
        let result = run_codex(
            &env,
            "demo--team",
            &["resume".to_string(), session_id.to_string()],
            None,
            Some(session_id),
        );
        match original_real_codex_bin {
            Some(path) => unsafe {
                std::env::set_var("REAL_CODEX_BIN", path);
            },
            None => unsafe {
                std::env::remove_var("REAL_CODEX_BIN");
            },
        }

        assert_eq!(result.expect("run codex"), 0);
        assert!(
            env.base_home
                .join(MANAGED_CODEX_HOME_DIR)
                .join("demo--team")
                .join("sessions/2026/04/05/rollout-2026-04-05T01-05-50-019d59ac-3124-7f81-8d98-892eb3306a0a.jsonl")
                .exists(),
            "expected explicit resume session file to be staged into the managed home"
        );
        assert!(
            std::fs::read_to_string(
                env.base_home
                    .join(MANAGED_CODEX_HOME_DIR)
                    .join("demo--team")
                    .join("session_index.jsonl")
            )
            .expect("read managed session index")
            .contains(session_id),
            "expected explicit resume session index row to be staged into the managed home"
        );
    }

    #[test]
    fn codex_command_passes_real_codex_bin_override_when_present() {
        let _guard = env_guard();
        let env = test_env("real-codex-bin");
        let fake_bin = env.base_home.join("bin").join("codex-real");
        std::fs::create_dir_all(fake_bin.parent().expect("parent")).expect("mkdir");
        std::fs::write(&fake_bin, "#!/bin/sh\nexit 0\n").expect("write fake bin");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&fake_bin).expect("stat").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_bin, perms).expect("chmod");
        }

        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_bin);
        }
        let command = codex_command(&env, "demo--team", &["--help".to_string()]).expect("command");
        unsafe {
            std::env::remove_var("REAL_CODEX_BIN");
        }

        let vars = command
            .get_envs()
            .filter_map(|(key, value)| {
                value.map(|v| {
                    (
                        key.to_string_lossy().into_owned(),
                        v.to_string_lossy().into_owned(),
                    )
                })
            })
            .collect::<std::collections::BTreeMap<_, _>>();

        let got = vars.get("REAL_CODEX_BIN").expect("REAL_CODEX_BIN");
        assert_eq!(
            std::fs::canonicalize(got).expect("canonicalize REAL_CODEX_BIN"),
            std::fs::canonicalize(&fake_bin).expect("canonicalize fake bin")
        );
    }

    #[test]
    fn codex_command_prefers_real_binary_over_wrapper_path() {
        let _guard = env_guard();
        let env = test_env("real-codex-program");
        let fake_bin = env.base_home.join("bin").join("codex-real");
        std::fs::create_dir_all(fake_bin.parent().expect("parent")).expect("mkdir");
        std::fs::write(&fake_bin, "#!/bin/sh\nexit 0\n").expect("write fake bin");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&fake_bin).expect("stat").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_bin, perms).expect("chmod");
        }

        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_bin);
        }
        let command = codex_command(&env, "demo--team", &["--help".to_string()]).expect("command");
        unsafe {
            std::env::remove_var("REAL_CODEX_BIN");
        }

        assert_eq!(
            std::fs::canonicalize(command.get_program()).expect("canonicalize command program"),
            std::fs::canonicalize(&fake_bin).expect("canonicalize fake bin")
        );
    }

    #[test]
    fn parse_codex_version_extracts_semver_token() {
        assert_eq!(
            parse_codex_version("codex-cli 0.121.0\n"),
            Some("0.121.0".to_string())
        );
        assert_eq!(parse_codex_version("Codex CLI\n"), None);
    }

    #[test]
    fn with_required_config_overrides_appends_overrides_by_default() {
        let args = vec!["resume".to_string(), "--last".to_string()];
        assert_eq!(
            with_required_config_overrides(&args),
            vec![
                "-c".to_string(),
                "check_for_update_on_startup=false".to_string(),
                "-c".to_string(),
                "cli_auth_credentials_store=\"file\"".to_string(),
                "resume".to_string(),
                "--last".to_string(),
            ]
        );
    }

    #[test]
    fn with_required_config_overrides_respects_existing_overrides() {
        let args = vec![
            "resume".to_string(),
            "--config".to_string(),
            "check_for_update_on_startup=true".to_string(),
            "--config".to_string(),
            "cli_auth_credentials_store=\"keyring\"".to_string(),
        ];
        assert_eq!(
            with_required_config_overrides(&args),
            vec![
                "-c".to_string(),
                "cli_auth_credentials_store=\"file\"".to_string(),
                "resume".to_string(),
                "--config".to_string(),
                "check_for_update_on_startup=true".to_string(),
            ]
        );
    }

    #[test]
    fn with_required_config_overrides_inserts_overrides_before_double_dash_payload() {
        let args = vec![
            "exec".to_string(),
            "--".to_string(),
            "printf".to_string(),
            "-c".to_string(),
            "check_for_update_on_startup=true".to_string(),
        ];
        assert_eq!(
            with_required_config_overrides(&args),
            vec![
                "-c".to_string(),
                "check_for_update_on_startup=false".to_string(),
                "-c".to_string(),
                "cli_auth_credentials_store=\"file\"".to_string(),
                "exec".to_string(),
                "--".to_string(),
                "printf".to_string(),
                "-c".to_string(),
                "check_for_update_on_startup=true".to_string(),
            ]
        );
    }

    #[test]
    #[cfg(unix)]
    fn native_codex_exists_uses_real_codex_override_without_path_entry() {
        let _guard = env_guard();
        let env = test_env("native-codex-exists");
        let fake_bin = env.base_home.join("bin").join("codex-real");
        std::fs::create_dir_all(fake_bin.parent().expect("parent")).expect("mkdir");
        std::fs::write(&fake_bin, "#!/bin/sh\nexit 0\n").expect("write fake bin");
        let mut perms = std::fs::metadata(&fake_bin).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_bin, perms).expect("chmod");

        unsafe {
            std::env::set_var("REAL_HOME", &env.base_home);
            std::env::set_var("HOME", &env.base_home);
            std::env::set_var("REAL_CODEX_BIN", &fake_bin);
            std::env::set_var("PATH", "/usr/bin:/bin");
        }
        let exists = native_codex_exists();
        unsafe {
            std::env::remove_var("REAL_HOME");
            std::env::remove_var("HOME");
            std::env::remove_var("REAL_CODEX_BIN");
            std::env::remove_var("PATH");
        }

        assert!(
            exists,
            "expected REAL_CODEX_BIN override to count as native Codex"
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

        assert!(!cache_path.exists(), "stale cache should be moved aside");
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
    fn codex_command_reconciles_shared_and_account_models_cache_before_launch() {
        let _guard = env_guard();
        let env = test_env("command-reconciles-cache");
        let fake_bin = env.base_home.join("bin").join("codex-real");
        std::fs::create_dir_all(fake_bin.parent().expect("parent")).expect("mkdir");
        std::fs::write(
            &fake_bin,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\n  echo 'codex-cli 0.121.0'\n  exit 0\nfi\nexit 0\n",
        )
        .expect("write fake bin");
        let mut perms = std::fs::metadata(&fake_bin).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_bin, perms).expect("chmod");

        let shared_cache = env.base_home.join(".codex").join("models_cache.json");
        std::fs::create_dir_all(shared_cache.parent().expect("shared parent")).expect("mkdir");
        std::fs::write(&shared_cache, r#"{"client_version":"0.118.0"}"#).expect("write shared");

        let account_cache = env
            .accounts_root
            .join("demo--team")
            .join(".codex")
            .join("models_cache.json");
        std::fs::create_dir_all(account_cache.parent().expect("account parent")).expect("mkdir");
        std::fs::write(&account_cache, r#"{"client_version":"0.118.0"}"#).expect("write account");

        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_bin);
        }
        let _ = codex_command(&env, "demo--team", &["resume".to_string()]).expect("command");
        unsafe {
            std::env::remove_var("REAL_CODEX_BIN");
        }

        assert!(!shared_cache.exists(), "shared stale cache should be moved");
        assert!(
            !account_cache.exists(),
            "account stale cache should be moved"
        );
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
        write_executable(
            &fake_codex,
            &format!(
                "#!/bin/sh\nset -eu\nif [ \"${{1:-}}\" = \"--version\" ]; then\n  printf '%s\\n' 'codex-cli 0.121.0'\n  exit 0\nfi\nif [ \"${{CODEX_HOME+x}}\" = x ]; then\n  echo CODEX_HOME-was-set >&2\n  exit 42\nfi\ncase \" $* \" in\n  *' cli_auth_credentials_store=\"file\" '*) ;;\n  *) echo missing-file-auth >&2; exit 43 ;;\nesac\nprintf '{{\"argv\":%s,\"home\":\"%s\",\"account\":\"%s\"}}\\n' \"$(printf '%s\\n' \"$*\" | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read().strip()))')\" \"$HOME\" \"$CDX_ACCOUNT_KEY\" > {}\nprintf '%s\\n' '{{\"agent_identity\":{{\"account_id\":\"acct-demo\"}},\"tokens\":{{\"refresh_token\":\"new\"}}}}' > \"$HOME/.codex/auth.json\"\n",
                capture.display()
            ),
        );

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
            !env.base_home.join(MANAGED_CODEX_HOME_DIR).exists(),
            "normal selected-account launch must not create .codex-cdx"
        );
        let captured = std::fs::read_to_string(capture).expect("read fake codex capture");
        assert!(captured.contains("cli_auth_credentials_store=\\\"file\\\""));
        assert!(!captured.contains("keyring"));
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
        write_executable(
            &fake_codex,
            "#!/bin/sh\nset -eu\nprintf '%s\n' '{\"agent_identity\":{\"account_id\":\"acct-other\"},\"tokens\":{\"refresh_token\":\"wrong\"}}' > \"$HOME/.codex/auth.json\"\n",
        );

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
    fn run_selected_account_writes_back_unknown_identity_when_activation_is_unchanged() {
        let _guard = env_guard();
        let env = test_env("run-selected-unknown-identity");
        let account = test_account(
            &env,
            "demo--team",
            "{\"tokens\":{\"refresh_token\":\"old\"}}\n",
        );
        let fake_codex = env.base_home.join("fake-bin").join("codex");
        write_executable(
            &fake_codex,
            "#!/bin/sh\nset -eu\nprintf '%s\n' '{\"tokens\":{\"refresh_token\":\"new\"}}' > \"$HOME/.codex/auth.json\"\n",
        );

        let original_real_codex_bin = std::env::var_os("REAL_CODEX_BIN");
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
        }
        let result = run_selected_account_codex(&env, &account, &["run".to_string()]);
        restore_env("REAL_CODEX_BIN", original_real_codex_bin);

        assert_eq!(result.expect("run selected account"), 0);
        assert_eq!(
            std::fs::read_to_string(&account.auth_file).expect("read account auth"),
            "{\"tokens\":{\"refresh_token\":\"new\"}}\n"
        );
    }

    #[test]
    #[cfg(unix)]
    fn run_codex_skips_session_pinning_for_help_invocations() {
        let _guard = env_guard();
        let env = test_env("run-codex-help");
        std::fs::create_dir_all(&env.shared_codex_dir).expect("create shared codex dir");
        std::fs::create_dir_all(env.accounts_root.join("cache")).expect("create accounts root");
        if let Some(parent) = env.session_index_file.parent() {
            std::fs::create_dir_all(parent).expect("create session index parent");
        }
        std::fs::write(
            &env.session_index_file,
            "{\"id\":\"bbbbbbbb-2222-2222-2222-222222222222\",\"thread_name\":\"newer\",\"updated_at\":\"2026-04-04T00:00:02Z\"}\n",
        )
        .expect("write session index");

        let fake_bin_dir = env.base_home.join("bin");
        std::fs::create_dir_all(&fake_bin_dir).expect("create fake bin dir");
        let fake_codex = fake_bin_dir.join("codex");
        std::fs::write(
            &fake_codex,
            "#!/bin/sh
exit 0
",
        )
        .expect("write fake codex");
        let mut perms = std::fs::metadata(&fake_codex)
            .expect("stat fake codex")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_codex, perms).expect("chmod fake codex");

        let original_path = std::env::var_os("PATH");
        let new_path = match &original_path {
            Some(path) => format!(
                "{}:{}",
                fake_bin_dir.display(),
                std::path::PathBuf::from(path).display()
            ),
            None => fake_bin_dir.display().to_string(),
        };
        unsafe {
            std::env::set_var("PATH", new_path);
        }
        let result = run_codex(&env, "demo--team", &["--help".to_string()], None, None);
        match original_path {
            Some(path) => unsafe {
                std::env::set_var("PATH", path);
            },
            None => unsafe {
                std::env::remove_var("PATH");
            },
        }

        assert_eq!(result.expect("run codex"), 0);
        assert!(
            !env.session_pins_file.exists(),
            "help and version invocations should not create session pins"
        );
    }

    #[test]
    #[cfg(unix)]
    fn activate_account_mirrors_auth_with_private_permissions() {
        let env = test_env("activate-account-private-auth");
        let account_root = env.accounts_root.join("demo--team");
        let auth_file = account_root.join(".codex").join("auth.json");
        std::fs::create_dir_all(auth_file.parent().expect("auth dir")).expect("mkdir");
        std::fs::write(&auth_file, "{\"tokens\":{\"refresh_token\":\"secret\"}}\n")
            .expect("write auth");

        let account = Account {
            key: "demo--team".to_string(),
            root: account_root,
            auth_file,
            metadata: super::super::accounts::AccountMetadata::default(),
        };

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

    #[test]
    #[cfg(unix)]
    fn run_codex_persists_updated_auth_back_to_account_snapshot() {
        let _guard = env_guard();
        let env = test_env("run-codex-persists-auth");
        let account_root = env.accounts_root.join("demo--team");
        let auth_file = account_root.join(".codex").join("auth.json");
        std::fs::create_dir_all(auth_file.parent().expect("auth dir")).expect("mkdir");
        std::fs::write(&auth_file, "{\"tokens\":{\"refresh_token\":\"old\"}}\n")
            .expect("write original auth");

        let account = Account {
            key: "demo--team".to_string(),
            root: account_root,
            auth_file: auth_file.clone(),
            metadata: super::super::accounts::AccountMetadata::default(),
        };
        activate_account(&env, &account).expect("activate account");

        let fake_bin_dir = env.base_home.join("fake-bin");
        std::fs::create_dir_all(&fake_bin_dir).expect("create fake bin dir");
        let fake_codex = fake_bin_dir.join("codex");
        std::fs::write(
            &fake_codex,
            "#!/bin/sh\nset -eu\nif [ \"${1:-}\" = \"--version\" ]; then\n  printf '%s\\n' 'codex-cli 0.121.0'\n  exit 0\nfi\nprintf '%s\\n' '{\"tokens\":{\"refresh_token\":\"new\"}}' > \"$HOME/.codex/auth.json\"\n",
        )
        .expect("write fake codex");
        let mut perms = std::fs::metadata(&fake_codex)
            .expect("stat fake codex")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_codex, perms).expect("chmod fake codex");

        let original_path = std::env::var_os("PATH");
        let original_real_codex_bin = std::env::var_os("REAL_CODEX_BIN");
        let new_path = match &original_path {
            Some(path) => format!(
                "{}:{}",
                fake_bin_dir.display(),
                std::path::PathBuf::from(path).display()
            ),
            None => fake_bin_dir.display().to_string(),
        };
        unsafe {
            std::env::set_var("PATH", new_path);
            std::env::set_var("CDX_DISABLE_MANAGED_CODEX_HOME", "1");
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
        }
        let result = run_codex(&env, "demo--team", &["--help".to_string()], None, None);
        match original_path {
            Some(path) => unsafe {
                std::env::set_var("PATH", path);
            },
            None => unsafe {
                std::env::remove_var("PATH");
            },
        }
        unsafe {
            std::env::remove_var("CDX_DISABLE_MANAGED_CODEX_HOME");
        }
        match original_real_codex_bin {
            Some(path) => unsafe {
                std::env::set_var("REAL_CODEX_BIN", path);
            },
            None => unsafe {
                std::env::remove_var("REAL_CODEX_BIN");
            },
        }

        assert_eq!(result.expect("run codex"), 0);
        assert_eq!(
            std::fs::read_to_string(auth_file).expect("read account auth"),
            "{\"tokens\":{\"refresh_token\":\"new\"}}\n"
        );
    }

    #[test]
    #[cfg(unix)]
    fn run_codex_shared_home_syncs_account_auth_back_to_shared_auth() {
        let _guard = env_guard();
        let env = test_env("run-codex-managed-home-auth");
        let account_root = env.accounts_root.join("demo--team");
        let auth_file = account_root.join(".codex").join("auth.json");
        std::fs::create_dir_all(auth_file.parent().expect("auth dir")).expect("mkdir");
        std::fs::create_dir_all(&env.shared_codex_dir).expect("shared codex dir");
        std::fs::write(&auth_file, "{\"tokens\":{\"refresh_token\":\"old\"}}\n")
            .expect("write original auth");

        let account = Account {
            key: "demo--team".to_string(),
            root: account_root,
            auth_file: auth_file.clone(),
            metadata: super::super::accounts::AccountMetadata::default(),
        };
        activate_account(&env, &account).expect("activate account");

        let fake_bin_dir = env.base_home.join("fake-bin");
        std::fs::create_dir_all(&fake_bin_dir).expect("create fake bin dir");
        let fake_codex = fake_bin_dir.join("codex");
        std::fs::write(
            &fake_codex,
            "#!/bin/sh\nset -eu\nif [ \"${1:-}\" = \"--version\" ]; then\n  printf '%s\\n' 'codex-cli 0.121.0'\n  exit 0\nfi\nprintf '%s\\n' '{\"tokens\":{\"refresh_token\":\"new\"}}' > \"$HOME/.codex/auth.json\"\n",
        )
        .expect("write fake codex");
        let mut perms = std::fs::metadata(&fake_codex)
            .expect("stat fake codex")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_codex, perms).expect("chmod fake codex");

        let original_path = std::env::var_os("PATH");
        let original_real_codex_bin = std::env::var_os("REAL_CODEX_BIN");
        let new_path = match &original_path {
            Some(path) => format!(
                "{}:{}",
                fake_bin_dir.display(),
                std::path::PathBuf::from(path).display()
            ),
            None => fake_bin_dir.display().to_string(),
        };
        unsafe {
            std::env::set_var("PATH", new_path);
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
        }
        let result = run_codex(&env, "demo--team", &["--help".to_string()], None, None);
        match original_path {
            Some(path) => unsafe {
                std::env::set_var("PATH", path);
            },
            None => unsafe {
                std::env::remove_var("PATH");
            },
        }
        match original_real_codex_bin {
            Some(path) => unsafe {
                std::env::set_var("REAL_CODEX_BIN", path);
            },
            None => unsafe {
                std::env::remove_var("REAL_CODEX_BIN");
            },
        }

        assert_eq!(result.expect("run codex"), 0);
        assert_eq!(
            std::fs::read_to_string(&auth_file).expect("read account auth"),
            "{\"tokens\":{\"refresh_token\":\"new\"}}\n"
        );
        assert_eq!(
            std::fs::read_to_string(&env.shared_auth_file).expect("read shared auth"),
            "{\"tokens\":{\"refresh_token\":\"new\"}}\n"
        );
    }

    /// VAL-AUTH-001: persist_runtime_auth copies refreshed runtime auth to the account snapshot.
    ///
    /// Simulates the case where a codex run modified auth.json in the runtime home (e.g. token
    /// refresh).  After calling persist_runtime_auth, the updated content must appear in the
    /// account's auth_file.
    #[test]
    fn test_persist_runtime_auth_copies_refreshed_auth_to_account_snapshot() {
        let env = test_env("persist-auth-writeback");
        let account = "demo--team";

        // Set up account auth file with the original token.
        let account_auth = account_auth_file(&env, account);
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        std::fs::write(&account_auth, "{\"tokens\":{\"refresh_token\":\"old\"}}\n")
            .expect("write original auth");

        // Create a runtime home scoped to this account and write a refreshed auth.json there.
        let codex_home = env.base_home.join(MANAGED_CODEX_HOME_DIR).join(account);
        std::fs::create_dir_all(&codex_home).expect("mkdir runtime home");
        let runtime_auth = codex_home.join("auth.json");
        std::fs::write(
            &runtime_auth,
            "{\"tokens\":{\"refresh_token\":\"refreshed\"}}\n",
        )
        .expect("write refreshed runtime auth");

        persist_runtime_auth(&env, account, Some(&codex_home)).expect("persist auth");

        assert_eq!(
            std::fs::read_to_string(&account_auth).expect("read account auth"),
            "{\"tokens\":{\"refresh_token\":\"refreshed\"}}\n",
            "refreshed auth must be written back to the account snapshot"
        );
    }

    /// VAL-AUTH-002 (matching): persist_runtime_auth with a correctly scoped runtime home AND
    /// matching identity fields passes the identity guard without error.
    #[test]
    fn test_persist_runtime_auth_identity_guard_passes_for_matching_account() {
        let env = test_env("persist-auth-identity-match");
        let account = "demo--team";

        let account_auth = account_auth_file(&env, account);
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        // Account snapshot has tokens.account_id = "acct-demo-team"
        std::fs::write(
            &account_auth,
            "{\"tokens\":{\"refresh_token\":\"v1\",\"account_id\":\"acct-demo-team\"}}\n",
        )
        .expect("write auth");

        // Runtime auth also has tokens.account_id = "acct-demo-team" — same identity.
        let codex_home = env.base_home.join(MANAGED_CODEX_HOME_DIR).join(account);
        std::fs::create_dir_all(&codex_home).expect("mkdir");
        std::fs::write(
            codex_home.join("auth.json"),
            "{\"tokens\":{\"refresh_token\":\"v2\",\"account_id\":\"acct-demo-team\"}}\n",
        )
        .expect("write runtime auth");

        // No error expected.
        persist_runtime_auth(&env, account, Some(&codex_home)).expect("persist auth");

        assert_eq!(
            std::fs::read_to_string(&account_auth).expect("read account auth"),
            "{\"tokens\":{\"refresh_token\":\"v2\",\"account_id\":\"acct-demo-team\"}}\n"
        );
    }

    /// VAL-AUTH-002 (mismatch, account_id): persist_runtime_auth returns Err when the runtime
    /// auth has a different tokens.account_id than the account snapshot.
    #[test]
    fn test_persist_runtime_auth_identity_guard_fires_for_mismatched_account_id() {
        let env = test_env("persist-auth-identity-mismatch-account-id");
        let account = "demo--team";

        let account_auth = account_auth_file(&env, account);
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        // Account snapshot is for "acct-demo-team"
        std::fs::write(
            &account_auth,
            "{\"tokens\":{\"refresh_token\":\"original\",\"account_id\":\"acct-demo-team\"}}\n",
        )
        .expect("write auth");

        // Runtime auth belongs to a different account — "acct-other-user".
        let codex_home = env.base_home.join(MANAGED_CODEX_HOME_DIR).join(account);
        std::fs::create_dir_all(&codex_home).expect("mkdir");
        std::fs::write(
            codex_home.join("auth.json"),
            "{\"tokens\":{\"refresh_token\":\"wrong\",\"account_id\":\"acct-other-user\"}}\n",
        )
        .expect("write other auth");

        let result = persist_runtime_auth(&env, account, Some(&codex_home));

        assert!(
            result.is_err(),
            "identity guard should return Err for mismatched account_id"
        );
        let err_msg = format!("{:?}", result.unwrap_err());
        assert!(
            err_msg.contains("identity mismatch"),
            "error should mention identity mismatch; got: {err_msg}"
        );
        // Account auth file must NOT have been overwritten.
        assert_eq!(
            std::fs::read_to_string(&account_auth).expect("read account auth"),
            "{\"tokens\":{\"refresh_token\":\"original\",\"account_id\":\"acct-demo-team\"}}\n",
            "account auth must not be changed when identity guard fires"
        );
    }

    /// VAL-ISO-001: resolve_launch_codex_home returns a path that contains the account key.
    #[test]
    #[ignore = "legacy managed CODEX_HOME test; normal launch now leaves CODEX_HOME unset"]
    fn test_isolation_codex_home_contains_account_key() {
        let _guard = env_guard();
        let env = test_env("iso-codex-home-key");
        let account = "acme--alice";
        let account_auth = account_auth_file(&env, account);
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        std::fs::write(&account_auth, "{\"tokens\":{}}\n").expect("write auth");

        let codex_home = resolve_launch_codex_home(&env, account)
            .expect("resolve")
            .expect("home");

        assert!(
            codex_home.components().any(|c| c.as_os_str() == account),
            "CODEX_HOME {:?} must contain account key '{}' as a path component",
            codex_home,
            account
        );
    }

    /// VAL-ISO-002: Two accounts get fully disjoint runtime homes. A sentinel file written
    /// in one account's CODEX_HOME is not visible in the other account's CODEX_HOME.
    #[test]
    #[ignore = "legacy managed CODEX_HOME test; concurrency is now serialized around shared auth"]
    fn test_isolation_two_accounts_disjoint_file_trees() {
        let _guard = env_guard();
        let env = test_env("iso-disjoint-trees");
        let account_a = "acme--alice";
        let account_b = "acme--bob";

        for account in [account_a, account_b] {
            let auth = account_auth_file(&env, account);
            std::fs::create_dir_all(auth.parent().expect("auth parent")).expect("mkdir");
            std::fs::write(&auth, "{\"tokens\":{}}\n").expect("write auth");
        }

        let home_a = resolve_launch_codex_home(&env, account_a)
            .expect("resolve a")
            .expect("home a");
        let home_b = resolve_launch_codex_home(&env, account_b)
            .expect("resolve b")
            .expect("home b");

        // Paths must differ.
        assert_ne!(home_a, home_b, "accounts must have distinct runtime homes");

        // Write sentinel files in each home.
        let sentinel_a = home_a.join("sentinel_alice.txt");
        let sentinel_b = home_b.join("sentinel_bob.txt");
        std::fs::write(&sentinel_a, "alice was here").expect("write sentinel a");
        std::fs::write(&sentinel_b, "bob was here").expect("write sentinel b");

        // Each sentinel must be visible only in its own home.
        assert!(
            sentinel_a.exists(),
            "sentinel_alice.txt must exist in alice's home"
        );
        assert!(
            sentinel_b.exists(),
            "sentinel_bob.txt must exist in bob's home"
        );
        assert!(
            !home_b.join("sentinel_alice.txt").exists(),
            "alice's sentinel must NOT be visible in bob's home"
        );
        assert!(
            !home_a.join("sentinel_bob.txt").exists(),
            "bob's sentinel must NOT be visible in alice's home"
        );
    }

    /// VAL-ISO-003: When CDX_CODEX_HOME is set to a flat (non-account-scoped) path,
    /// resolve_launch_codex_home must return an error instead of proceeding.
    #[test]
    #[ignore = "legacy managed CODEX_HOME test; normal launch ignores ambient CODEX_HOME"]
    fn test_isolation_launch_refuses_non_account_scoped_codex_home() {
        let _guard = env_guard();
        let env = test_env("iso-refuse-flat-home");
        let account = "acme--alice";
        // A flat path that does not contain the account key.
        let flat_home = env.base_home.join("shared-codex-home");
        std::fs::create_dir_all(&flat_home).expect("mkdir flat home");

        let account_auth = account_auth_file(&env, account);
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        std::fs::write(&account_auth, "{\"tokens\":{}}\n").expect("write auth");

        unsafe {
            std::env::set_var("CDX_CODEX_HOME", &flat_home);
        }
        let result = resolve_launch_codex_home(&env, account);
        unsafe {
            std::env::remove_var("CDX_CODEX_HOME");
        }

        assert!(
            result.is_err(),
            "resolve_launch_codex_home must return an error for a non-account-scoped CDX_CODEX_HOME path"
        );
        let err_msg = format!("{:?}", result.unwrap_err());
        assert!(
            err_msg.contains(account),
            "error message must mention the account key; got: {err_msg}"
        );
    }

    /// VAL-ISO-004: The debug_assert in resolve_launch_codex_home fires when the managed path
    /// does not contain the account key (only in debug builds).
    ///
    /// We test the guard indirectly via VAL-ISO-003 (the bail! that executes first in release
    /// builds). This test confirms the bail! rejects flat paths consistently.
    #[test]
    #[ignore = "legacy managed CODEX_HOME test; normal launch ignores ambient CODEX_HOME"]
    fn test_isolation_runtime_guard_rejects_path_without_account_key() {
        let _guard = env_guard();
        let env = test_env("iso-guard-mismatch");
        let account = "acme--alice";
        // Simulate a path for a completely different account — no component matches "acme--alice".
        let wrong_home = env.base_home.join(MANAGED_CODEX_HOME_DIR).join("acme--bob");
        std::fs::create_dir_all(&wrong_home).expect("mkdir wrong home");

        let account_auth = account_auth_file(&env, account);
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        std::fs::write(&account_auth, "{\"tokens\":{}}\n").expect("write auth");

        unsafe {
            std::env::set_var("CDX_CODEX_HOME", &wrong_home);
        }
        let result = resolve_launch_codex_home(&env, account);
        unsafe {
            std::env::remove_var("CDX_CODEX_HOME");
        }

        assert!(
            result.is_err(),
            "guard must reject a CODEX_HOME that belongs to a different account"
        );
    }

    /// VAL-STALE-001 (positive): detect_stale_shared_state returns diagnostics when old-layout
    /// sentinel files exist at the CODEX_HOME parent level.
    #[test]
    fn test_stale_state_detection_triggers_for_old_layout_files() {
        let env = test_env("stale-detect-positive");
        let codex_home_parent = env.base_home.join(MANAGED_CODEX_HOME_DIR);
        std::fs::create_dir_all(&codex_home_parent).expect("mkdir codex_home_parent");

        // Place a subset of old-layout sentinel files directly at the parent level.
        let stale_file = codex_home_parent.join("session_index.jsonl");
        std::fs::write(&stale_file, "stale\n").expect("write stale file");
        let stale_db = codex_home_parent.join("state_5.sqlite");
        std::fs::write(&stale_db, "stale\n").expect("write stale db");
        let stale_dir = codex_home_parent.join("sessions");
        std::fs::create_dir_all(&stale_dir).expect("create stale dir");

        let diagnostics = detect_stale_shared_state(&codex_home_parent);

        assert!(
            !diagnostics.is_empty(),
            "expected stale-state diagnostics but got none"
        );
        let paths: Vec<_> = diagnostics.iter().map(|d| d.path.clone()).collect();
        assert!(
            paths.contains(&stale_file),
            "session_index.jsonl should be detected; got: {paths:?}"
        );
        assert!(
            paths.contains(&stale_db),
            "state_5.sqlite should be detected; got: {paths:?}"
        );
        assert!(
            paths.contains(&stale_dir),
            "sessions/ dir should be detected; got: {paths:?}"
        );
    }

    /// VAL-STALE-001 (negative): detect_stale_shared_state returns no diagnostics when sentinel
    /// files exist only under account sub-directories (the correct new layout).
    #[test]
    fn test_stale_state_detection_clean_for_account_scoped_layout() {
        let env = test_env("stale-detect-negative");
        let codex_home_parent = env.base_home.join(MANAGED_CODEX_HOME_DIR);
        let account_home = codex_home_parent.join("acme--alice");
        std::fs::create_dir_all(&account_home).expect("mkdir account_home");

        // Sentinels are correctly placed *inside* the account sub-directory.
        std::fs::write(account_home.join("session_index.jsonl"), "ok\n")
            .expect("write account session index");
        std::fs::write(account_home.join("state_5.sqlite"), "ok\n")
            .expect("write account state db");
        std::fs::create_dir_all(account_home.join("sessions")).expect("create account sessions");

        let diagnostics = detect_stale_shared_state(&codex_home_parent);

        assert!(
            diagnostics.is_empty(),
            "expected no stale-state diagnostics for clean account-scoped layout, got: {diagnostics:?}"
        );
    }

    /// VAL-AUTH-002 (mismatch, path): persist_runtime_auth returns Err when the runtime home
    /// path does not contain the account key — regardless of identity fields in auth.json.
    #[test]
    fn test_persist_runtime_auth_identity_guard_fires_for_mismatched_account() {
        let env = test_env("persist-auth-identity-mismatch");
        let account = "demo--team";

        let account_auth = account_auth_file(&env, account);
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        std::fs::write(
            &account_auth,
            "{\"tokens\":{\"refresh_token\":\"original\"}}\n",
        )
        .expect("write auth");

        // codex_home belongs to a *different* account — the key "other-account" is not "demo--team".
        let other_home = env
            .base_home
            .join(MANAGED_CODEX_HOME_DIR)
            .join("other-account");
        std::fs::create_dir_all(&other_home).expect("mkdir other home");
        std::fs::write(
            other_home.join("auth.json"),
            "{\"tokens\":{\"refresh_token\":\"wrong\"}}\n",
        )
        .expect("write other auth");

        // The path guard returns Err (not a panic) for a mismatched codex_home/account.
        let result = persist_runtime_auth(&env, "demo--team", Some(&other_home));

        assert!(
            result.is_err(),
            "path guard should return Err for mismatched codex_home/account"
        );
        // Account auth file must NOT have been overwritten by the cross-account auth.
        assert_eq!(
            std::fs::read_to_string(&account_auth).expect("read account auth"),
            "{\"tokens\":{\"refresh_token\":\"original\"}}\n",
            "account auth must not be changed when the identity guard fires"
        );
    }

    #[test]
    fn max_session_duration_returns_none_when_unset() {
        let _guard = env_guard();
        unsafe {
            std::env::remove_var("CDX_MAX_SESSION_SECONDS");
        }
        assert!(max_session_duration().is_none());
    }

    #[test]
    fn max_session_duration_parses_valid_value() {
        let _guard = env_guard();
        unsafe {
            std::env::set_var("CDX_MAX_SESSION_SECONDS", "120");
        }
        let dur = max_session_duration();
        unsafe {
            std::env::remove_var("CDX_MAX_SESSION_SECONDS");
        }
        assert_eq!(dur, Some(Duration::from_secs(120)));
    }

    #[test]
    fn max_session_duration_ignores_zero() {
        let _guard = env_guard();
        unsafe {
            std::env::set_var("CDX_MAX_SESSION_SECONDS", "0");
        }
        let dur = max_session_duration();
        unsafe {
            std::env::remove_var("CDX_MAX_SESSION_SECONDS");
        }
        assert!(dur.is_none());
    }

    /// CDX_MAX_SESSION_SECONDS causes run_codex to kill a long-running child and return 124.
    #[test]
    #[cfg(unix)]
    fn run_codex_terminates_child_on_session_timeout() {
        let _guard = env_guard();
        let env = test_env("run-codex-timeout");
        std::fs::create_dir_all(&env.shared_codex_dir).expect("create shared codex dir");

        let fake_bin_dir = env.base_home.join("fake-bin");
        std::fs::create_dir_all(&fake_bin_dir).expect("create fake bin dir");
        let fake_codex = fake_bin_dir.join("codex");
        // A codex stub that sleeps forever (well, 120s) so the timeout fires first.
        // Use exec to replace the shell with sleep so SIGTERM reaches the process directly.
        std::fs::write(
            &fake_codex,
            "#!/bin/sh\nif [ \"${1:-}\" = \"--version\" ]; then\n  printf '%s\\n' 'codex-cli 0.121.0'\n  exit 0\nfi\nexec sleep 120\n",
        )
        .expect("write fake codex");
        let mut perms = std::fs::metadata(&fake_codex)
            .expect("stat fake codex")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_codex, perms).expect("chmod fake codex");

        let original_real_codex_bin = std::env::var_os("REAL_CODEX_BIN");
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
            std::env::set_var("CDX_MAX_SESSION_SECONDS", "1");
            std::env::set_var("CDX_DISABLE_MANAGED_CODEX_HOME", "1");
        }
        let start = Instant::now();
        let result = run_codex(&env, "demo--team", &["--help".to_string()], None, None);
        let elapsed = start.elapsed();
        unsafe {
            std::env::remove_var("CDX_MAX_SESSION_SECONDS");
            std::env::remove_var("CDX_DISABLE_MANAGED_CODEX_HOME");
        }
        match original_real_codex_bin {
            Some(path) => unsafe {
                std::env::set_var("REAL_CODEX_BIN", path);
            },
            None => unsafe {
                std::env::remove_var("REAL_CODEX_BIN");
            },
        }

        assert_eq!(
            result.expect("run codex"),
            124,
            "timeout exit code should be 124"
        );
        // Should finish within roughly 1s timeout + 5s grace + margin, but definitely under 15s.
        assert!(
            elapsed < Duration::from_secs(15),
            "timed out run took too long: {elapsed:?}"
        );
    }
}
