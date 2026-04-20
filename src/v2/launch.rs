use std::fs;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use rusqlite::OptionalExtension as _;
use rusqlite::params;
use serde::Deserialize;
use serde_json::Value;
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
const MANAGED_SKILLS_DIR: &str = "skills";
const EXCLUDED_MANAGED_SKILL_ENTRIES: &[&str] = &[
    "_revert_backups",
    "tlq5l-charisma-on-command",
    "tlq5l-hormozi",
];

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
    stage_explicit_resume_session(env, codex_home.as_deref(), explicit_session_id)?;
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
    let launch_args = with_update_check_disabled(args);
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

pub fn resolve_launch_codex_home(env: &Env, account: &str) -> Result<Option<PathBuf>> {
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
    if env_flag_enabled("CDX_DISABLE_MANAGED_CODEX_HOME") {
        return Ok(None);
    }

    let managed_home = nonempty_env_path("CDX_CODEX_HOME")?
        .unwrap_or_else(|| env.base_home.join(MANAGED_CODEX_HOME_DIR).join(account));

    // Guard (VAL-ISO-003 / VAL-ISO-004): CODEX_HOME must be account-scoped.
    // A flat shared path (e.g. ~/.codex-cdx/ without an account sub-directory) would cause
    // cross-account state bleed.  Bail out early with a clear error rather than proceeding.
    if !managed_home.components().any(|c| c.as_os_str() == account) {
        bail!(
            "CODEX_HOME path {:?} is not account-scoped: it does not contain the account key '{}' \
             as a path component. Launch aborted to prevent cross-account state bleed.",
            managed_home,
            account
        );
    }

    ensure_managed_codex_home(env, account, &managed_home)?;
    Ok(Some(managed_home))
}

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
    ensure_account_local_file(&managed_home.join("session_index.jsonl"))?;
    ensure_sqlite_local_file(&managed_home.join("state_5.sqlite"))?;

    fs::create_dir_all(managed_home.join("sessions"))?;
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
    stage_all_shared_sessions(env, managed_home);
    Ok(())
}

/// Pre-stage ALL shared sessions into the account-scoped managed home so that codex's built-in
/// session picker can find and resume any previously recorded session.  This is the batch
/// counterpart to [`stage_explicit_resume_session`] which only stages a single named session.
///
/// The function is intentionally fault-tolerant: individual file or sqlite failures are logged
/// as warnings and never abort the launch.
fn stage_all_shared_sessions(env: &Env, managed_home: &Path) {
    if let Err(err) = stage_all_shared_sessions_inner(env, managed_home) {
        warn!(
            error = %err,
            "failed to batch-stage shared sessions into managed home — continuing anyway"
        );
    }
}

fn stage_all_shared_sessions_inner(env: &Env, managed_home: &Path) -> Result<()> {
    let shared_sessions_root = env.shared_codex_dir.join("sessions");
    let managed_sessions_root = managed_home.join("sessions");

    // 1. Copy all session .jsonl files (skip existing).
    if shared_sessions_root.exists() {
        copy_session_files_recursive(
            &shared_sessions_root,
            &shared_sessions_root,
            &managed_sessions_root,
        )?;
    }

    // 2. Append missing session_index rows.
    stage_all_session_index_rows(env, managed_home)?;

    // 3. Batch-copy all thread rows from shared state_5.sqlite.
    stage_all_state_sqlite_threads(env, managed_home)?;

    Ok(())
}

/// Recursively copy session `.jsonl` files from `current_dir` (rooted at `shared_root`) into
/// `managed_root`, preserving relative directory structure.  Skips files that already exist at
/// the destination.
fn copy_session_files_recursive(
    shared_root: &Path,
    current_dir: &Path,
    managed_root: &Path,
) -> Result<()> {
    let entries = match fs::read_dir(current_dir) {
        Ok(entries) => entries,
        Err(err) => {
            warn!(dir = %current_dir.display(), error = %err, "failed to read shared sessions subdir");
            return Ok(());
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                warn!(error = %err, "failed to read dir entry in shared sessions");
                continue;
            }
        };
        let path = entry.path();
        // Follow symlinks: use fs::metadata (not symlink_metadata) for type checks.
        let meta = match fs::metadata(&path) {
            Ok(m) => m,
            Err(err) => {
                warn!(path = %path.display(), error = %err, "failed to stat shared session entry");
                continue;
            }
        };
        if meta.is_dir() {
            copy_session_files_recursive(shared_root, &path, managed_root)?;
        } else if meta.is_file() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if !name_str.ends_with(".jsonl") {
                continue;
            }
            let relative = match path.strip_prefix(shared_root) {
                Ok(r) => r,
                Err(_) => continue,
            };
            let dest = managed_root.join(relative);
            if dest.exists() {
                continue;
            }
            if let Err(err) = ensure_parent(&dest) {
                warn!(path = %dest.display(), error = %err, "failed to create parent for staged session file");
                continue;
            }
            if let Err(err) = copy_file_if_distinct(&path, &dest) {
                warn!(src = %path.display(), dst = %dest.display(), error = %err, "failed to copy shared session file");
            }
        }
    }
    Ok(())
}

/// Append any session_index rows from the shared index that are missing in the managed index.
fn stage_all_session_index_rows(env: &Env, managed_home: &Path) -> Result<()> {
    let shared_index = &env.session_index_file;
    if !shared_index.exists() {
        return Ok(());
    }
    let managed_index = managed_home.join("session_index.jsonl");

    // Collect existing IDs in the managed index.
    let existing_ids: std::collections::HashSet<String> = if managed_index.exists() {
        fs::read_to_string(&managed_index)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                serde_json::from_str::<Value>(line)
                    .ok()
                    .and_then(|v| v.get("id").and_then(Value::as_str).map(str::to_string))
            })
            .collect()
    } else {
        std::collections::HashSet::new()
    };

    let shared_text = fs::read_to_string(shared_index).with_context(|| {
        format!(
            "failed to read shared session_index {}",
            shared_index.display()
        )
    })?;

    let mut to_append = Vec::new();
    for line in shared_text.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(id) = row.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !existing_ids.contains(id) {
            to_append.push(line);
        }
    }

    if !to_append.is_empty() {
        ensure_parent(&managed_index)?;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&managed_index)
            .with_context(|| format!("failed to open {}", managed_index.display()))?;
        use std::io::Write as _;
        for line in to_append {
            writeln!(file, "{line}")
                .with_context(|| format!("failed to append to {}", managed_index.display()))?;
        }
    }
    Ok(())
}

/// Batch-copy ALL thread rows from the shared `state_5.sqlite` into the managed home's
/// `state_5.sqlite`, rewriting `rollout_path` to point at the managed sessions directory.
fn stage_all_state_sqlite_threads(env: &Env, managed_home: &Path) -> Result<()> {
    let shared_db_path = &env.state_sqlite_file;
    if !shared_db_path.exists() {
        return Ok(());
    }
    let managed_db_path = managed_home.join("state_5.sqlite");

    let shared_conn = rusqlite::Connection::open_with_flags(
        shared_db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;

    let table_exists: bool = shared_conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='threads'")?
        .exists([])?;
    if !table_exists {
        return Ok(());
    }

    let col_names: Vec<String> = {
        let mut stmt = shared_conn.prepare("PRAGMA table_info(threads)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    if col_names.is_empty() {
        return Ok(());
    }

    let rp_idx = col_names.iter().position(|c| c == "rollout_path");
    let shared_sessions_prefix = format!("{}/sessions/", env.shared_codex_dir.display());
    let managed_sessions_prefix = format!("{}/sessions/", managed_home.display());

    // Read all rows.
    let col_list = col_names.join(", ");
    let query = format!("SELECT {col_list} FROM threads");
    let mut stmt = shared_conn.prepare(&query)?;
    let all_rows: Vec<Vec<rusqlite::types::Value>> = stmt
        .query_map([], |row| {
            let mut vals = Vec::with_capacity(col_names.len());
            for idx in 0..col_names.len() {
                vals.push(row.get::<_, rusqlite::types::Value>(idx)?);
            }
            Ok(vals)
        })?
        .filter_map(|r| r.ok())
        .collect();

    if all_rows.is_empty() {
        return Ok(());
    }

    // Ensure the managed db has the threads table.
    let create_sql: Option<String> = shared_conn
        .prepare("SELECT sql FROM sqlite_master WHERE type='table' AND name='threads'")?
        .query_row([], |row| row.get(0))
        .optional()?;

    let managed_conn = rusqlite::Connection::open(&managed_db_path)?;
    if let Some(ddl) = create_sql {
        let ddl = ddl.replace("CREATE TABLE", "CREATE TABLE IF NOT EXISTS");
        managed_conn.execute_batch(&ddl)?;
    }

    let placeholders: Vec<&str> = (0..col_names.len()).map(|_| "?").collect();
    let upsert_sql = format!(
        "INSERT OR REPLACE INTO threads ({col_list}) VALUES ({})",
        placeholders.join(", ")
    );

    let tx = managed_conn.unchecked_transaction()?;
    for mut values in all_rows {
        // Rewrite rollout_path.
        if let Some(idx) = rp_idx {
            if let rusqlite::types::Value::Text(ref rp) = values[idx] {
                let rewritten = if rp.starts_with(&shared_sessions_prefix) {
                    format!(
                        "{}{}",
                        managed_sessions_prefix,
                        &rp[shared_sessions_prefix.len()..]
                    )
                } else {
                    let marker = "/sessions/";
                    if let Some(pos) = rp.find(marker) {
                        format!("{}{}", managed_sessions_prefix, &rp[pos + marker.len()..])
                    } else {
                        rp.clone()
                    }
                };
                values[idx] = rusqlite::types::Value::Text(rewritten);
            }
        }
        let params_ref: Vec<&dyn rusqlite::types::ToSql> = values
            .iter()
            .map(|v| v as &dyn rusqlite::types::ToSql)
            .collect();
        tx.execute(&upsert_sql, params_ref.as_slice())?;
    }
    tx.commit()?;

    Ok(())
}

fn stage_explicit_resume_session(
    env: &Env,
    codex_home: Option<&Path>,
    explicit_session_id: Option<&str>,
) -> Result<()> {
    let Some(codex_home) = codex_home else {
        return Ok(());
    };
    let Some(session_id) = explicit_session_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(());
    };

    let _ = crate::session::sync_global_session_names_if_needed_for_base_home(&env.base_home);
    stage_session_file_into_managed_home(env, codex_home, session_id)?;
    stage_session_index_row_into_managed_home(env, codex_home, session_id)?;
    stage_state_sqlite_thread_into_managed_home(env, codex_home, session_id);
    Ok(())
}

fn stage_session_file_into_managed_home(
    env: &Env,
    codex_home: &Path,
    session_id: &str,
) -> Result<()> {
    let shared_sessions_root = env.shared_codex_dir.join("sessions");
    let Some(shared_session_file) = find_session_file(&shared_sessions_root, session_id)? else {
        return Ok(());
    };
    let relative = shared_session_file
        .strip_prefix(&shared_sessions_root)
        .with_context(|| {
            format!(
                "failed to derive shared session path relative to {}",
                shared_sessions_root.display()
            )
        })?;
    let managed_session_file = codex_home.join("sessions").join(relative);
    if path_exists_or_link(&managed_session_file)? && managed_session_file.exists() {
        return Ok(());
    }
    ensure_parent(&managed_session_file)?;
    copy_file_if_distinct(&shared_session_file, &managed_session_file)?;
    Ok(())
}

fn find_session_file(sessions_root: &Path, session_id: &str) -> Result<Option<PathBuf>> {
    if !sessions_root.exists() {
        return Ok(None);
    }

    let mut stack = vec![sessions_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut entries = fs::read_dir(&dir)
            .with_context(|| format!("failed to read sessions dir {}", dir.display()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .with_context(|| format!("failed to enumerate sessions dir {}", dir.display()))?;
        entries.sort_by_key(|entry| entry.path());

        for entry in entries.into_iter().rev() {
            let path = entry.path();
            let file_type = entry
                .file_type()
                .with_context(|| format!("failed to stat {}", path.display()))?;
            if file_type.is_dir() {
                stack.push(path);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if name.ends_with(".jsonl") && name.contains(session_id) {
                return Ok(Some(path));
            }
        }
    }

    Ok(None)
}

fn stage_session_index_row_into_managed_home(
    env: &Env,
    codex_home: &Path,
    session_id: &str,
) -> Result<()> {
    let managed_index = codex_home.join("session_index.jsonl");
    if session_index_contains(&managed_index, session_id)? {
        return Ok(());
    }
    let Some(shared_row) = read_session_index_row(&env.session_index_file, session_id)? else {
        return Ok(());
    };
    ensure_parent(&managed_index)?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&managed_index)
        .with_context(|| format!("failed to open {}", managed_index.display()))?;
    use std::io::Write as _;
    writeln!(file, "{shared_row}")
        .with_context(|| format!("failed to append {}", managed_index.display()))?;
    Ok(())
}

/// Copy the `threads` row for the given session from the shared `state_5.sqlite` into the
/// managed home's `state_5.sqlite`, rewriting `rollout_path` to point at the managed home's
/// sessions directory.  Failures are logged but never block session resume.
fn stage_state_sqlite_thread_into_managed_home(env: &Env, codex_home: &Path, session_id: &str) {
    if let Err(err) = stage_state_sqlite_thread_inner(env, codex_home, session_id) {
        warn!(
            session_id = session_id,
            error = %err,
            "failed to stage state_5.sqlite thread entry for resume — continuing anyway"
        );
    }
}

fn stage_state_sqlite_thread_inner(env: &Env, codex_home: &Path, session_id: &str) -> Result<()> {
    let shared_db_path = &env.state_sqlite_file;
    if !shared_db_path.exists() {
        return Ok(());
    }
    let managed_db_path = codex_home.join("state_5.sqlite");

    // Open the shared database and look up the thread entry.
    let shared_conn = rusqlite::Connection::open_with_flags(
        shared_db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| {
        format!(
            "failed to open shared state_5.sqlite at {}",
            shared_db_path.display()
        )
    })?;

    // Check if the threads table exists at all.
    let table_exists: bool = shared_conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='threads'")?
        .exists([])?;
    if !table_exists {
        return Ok(());
    }

    // Read column names so we can do a faithful row copy.
    let col_names: Vec<String> = {
        let mut stmt = shared_conn.prepare("PRAGMA table_info(threads)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    if col_names.is_empty() {
        return Ok(());
    }

    // Find the row.  The `id` column stores the session/thread id.
    let col_list = col_names.join(", ");
    let query = format!("SELECT {col_list} FROM threads WHERE id = ?1");
    let mut stmt = shared_conn.prepare(&query)?;
    let row_values: Option<Vec<rusqlite::types::Value>> = stmt
        .query_row(params![session_id], |row| {
            let mut vals = Vec::with_capacity(col_names.len());
            for idx in 0..col_names.len() {
                vals.push(row.get::<_, rusqlite::types::Value>(idx)?);
            }
            Ok(vals)
        })
        .optional()?;

    let Some(mut values) = row_values else {
        return Ok(());
    };

    // Rewrite rollout_path: swap the shared sessions prefix for the managed home sessions dir.
    let shared_sessions_prefix = format!("{}/sessions/", env.shared_codex_dir.display());
    let managed_sessions_prefix = format!("{}/sessions/", codex_home.display());
    if let Some(rp_idx) = col_names.iter().position(|c| c == "rollout_path") {
        if let rusqlite::types::Value::Text(ref rp) = values[rp_idx] {
            let rewritten = if rp.starts_with(&shared_sessions_prefix) {
                format!(
                    "{}{}",
                    managed_sessions_prefix,
                    &rp[shared_sessions_prefix.len()..]
                )
            } else {
                // Try a broader heuristic: anything up to and including "/sessions/"
                let marker = "/sessions/";
                if let Some(pos) = rp.find(marker) {
                    format!("{}{}", managed_sessions_prefix, &rp[pos + marker.len()..])
                } else {
                    rp.clone()
                }
            };
            values[rp_idx] = rusqlite::types::Value::Text(rewritten);
        }
    }

    // Upsert into managed home sqlite.
    let managed_conn = rusqlite::Connection::open(&managed_db_path).with_context(|| {
        format!(
            "failed to open managed state_5.sqlite at {}",
            managed_db_path.display()
        )
    })?;

    // Ensure the threads table exists in the managed db with the same schema.
    let create_sql: Option<String> = shared_conn
        .prepare("SELECT sql FROM sqlite_master WHERE type='table' AND name='threads'")?
        .query_row([], |row| row.get(0))
        .optional()?;
    if let Some(ddl) = create_sql {
        let ddl = ddl.replace("CREATE TABLE", "CREATE TABLE IF NOT EXISTS");
        managed_conn.execute_batch(&ddl)?;
    }

    let placeholders: Vec<&str> = (0..col_names.len()).map(|_| "?").collect();
    let upsert_sql = format!(
        "INSERT OR REPLACE INTO threads ({col_list}) VALUES ({})",
        placeholders.join(", ")
    );
    let params_ref: Vec<&dyn rusqlite::types::ToSql> = values
        .iter()
        .map(|v| v as &dyn rusqlite::types::ToSql)
        .collect();
    managed_conn.execute(&upsert_sql, params_ref.as_slice())?;

    Ok(())
}

fn session_index_contains(index_path: &Path, session_id: &str) -> Result<bool> {
    Ok(read_session_index_row(index_path, session_id)?.is_some())
}

fn read_session_index_row(index_path: &Path, session_id: &str) -> Result<Option<String>> {
    if !index_path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(index_path)
        .with_context(|| format!("failed to read {}", index_path.display()))?;
    for line in text.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if id == session_id {
            return Ok(Some(line.to_string()));
        }
    }
    Ok(None)
}

fn account_auth_file(env: &Env, account: &str) -> PathBuf {
    env.accounts_root
        .join(account)
        .join(".codex")
        .join("auth.json")
}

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

/// Like [`ensure_account_local_file`] but for `.sqlite` files.  A 0-byte sqlite file is
/// corrupt and will cause the native codex binary to fail on resume.  Instead of creating an
/// empty file we just remove any stale symlink and let codex create the database on first use.
/// If a 0-byte file already exists (from a previous buggy run), we delete it as well.
fn ensure_sqlite_local_file(path: &Path) -> Result<()> {
    // Remove symlink if present (same as ensure_account_local_file).
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        fs::remove_file(path)
            .with_context(|| format!("failed to remove shared link {}", path.display()))?;
    }
    ensure_parent(path)?;
    // Repair: delete 0-byte sqlite files left by earlier buggy runs.
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() == 0 {
            fs::remove_file(path).with_context(|| {
                format!(
                    "failed to remove corrupt 0-byte sqlite file {}",
                    path.display()
                )
            })?;
        }
    }
    // Do NOT create the file — let the native binary create a valid sqlite database.
    Ok(())
}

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

fn is_excluded_managed_skill_entry(name: &str) -> bool {
    EXCLUDED_MANAGED_SKILL_ENTRIES.contains(&name)
}

fn ensure_optional_link(shared: &Path, target: &Path) -> Result<()> {
    if !path_exists_or_link(shared)? {
        return Ok(());
    }
    replace_with_link(shared, target)
}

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

fn copy_file_if_distinct(src: &Path, dst: &Path) -> Result<u64> {
    if paths_resolve_same(src, dst) {
        return Ok(0);
    }
    let src_bytes = fs::read(src).with_context(|| format!("failed to read {}", src.display()))?;
    let dst_bytes = fs::read(dst).unwrap_or_default();
    if src_bytes == dst_bytes {
        return Ok(0);
    }
    crate::atomic_write::atomic_write_bytes(dst, &src_bytes)
        .with_context(|| format!("failed to copy {} -> {}", src.display(), dst.display()))?;
    Ok(src_bytes.len() as u64)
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
fn symlink_path(src: &Path, dst: &Path) -> Result<()> {
    std::os::unix::fs::symlink(src, dst)
        .with_context(|| format!("failed to symlink {} -> {}", dst.display(), src.display()))
}

#[cfg(windows)]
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

fn with_update_check_disabled(args: &[String]) -> Vec<String> {
    if has_update_check_override(args) {
        return args.to_vec();
    }

    let mut launch_args = vec![
        "-c".to_string(),
        "check_for_update_on_startup=false".to_string(),
    ];
    launch_args.extend_from_slice(args);
    launch_args
}

fn has_update_check_override(args: &[String]) -> bool {
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--" {
            break;
        }
        let next = args.get(index + 1);
        if let Some(value) = config_override_value(arg, next) {
            if value
                .trim_start()
                .starts_with("check_for_update_on_startup=")
            {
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
    fn resolve_launch_codex_home_defaults_to_account_scoped_path() {
        let _guard = env_guard();
        let env = test_env("account-scoped-home");
        let account_auth = env.accounts_root.join("demo--team/.codex/auth.json");
        std::fs::create_dir_all(account_auth.parent().expect("auth parent")).expect("mkdir");
        std::fs::write(&account_auth, "{\"tokens\":{}}\n").expect("write auth");

        let managed_home = resolve_launch_codex_home(&env, "demo--team")
            .expect("resolve")
            .expect("home");

        assert_eq!(
            managed_home,
            env.base_home
                .join(MANAGED_CODEX_HOME_DIR)
                .join("demo--team")
        );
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
        let managed_home = resolve_launch_codex_home(&env, "demo--team")
            .expect("resolve")
            .expect("home");
        unsafe {
            std::env::remove_var("CODEX_HOME");
        }

        assert_eq!(
            managed_home,
            env.base_home
                .join(MANAGED_CODEX_HOME_DIR)
                .join("demo--team")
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
            !sessions_meta.file_type().is_symlink(),
            "sessions dir should stay local to the selected account"
        );
        assert!(sessions_meta.is_dir(), "sessions dir should exist");
    }

    #[test]
    #[cfg(unix)]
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

        assert_eq!(
            vars.get("REAL_CODEX_BIN"),
            Some(&fake_bin.display().to_string())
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

        assert_eq!(command.get_program(), fake_bin.as_os_str());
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
    fn with_update_check_disabled_appends_override_by_default() {
        let args = vec!["resume".to_string(), "--last".to_string()];
        assert_eq!(
            with_update_check_disabled(&args),
            vec![
                "-c".to_string(),
                "check_for_update_on_startup=false".to_string(),
                "resume".to_string(),
                "--last".to_string(),
            ]
        );
    }

    #[test]
    fn with_update_check_disabled_respects_existing_override() {
        let args = vec![
            "resume".to_string(),
            "--config".to_string(),
            "check_for_update_on_startup=true".to_string(),
        ];
        assert_eq!(with_update_check_disabled(&args), args);
    }

    #[test]
    fn with_update_check_disabled_inserts_override_before_double_dash_payload() {
        let args = vec![
            "exec".to_string(),
            "--".to_string(),
            "printf".to_string(),
            "-c".to_string(),
            "check_for_update_on_startup=true".to_string(),
        ];
        assert_eq!(
            with_update_check_disabled(&args),
            vec![
                "-c".to_string(),
                "check_for_update_on_startup=false".to_string(),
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
    fn run_codex_managed_home_syncs_account_auth_back_to_shared_auth() {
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
            "#!/bin/sh\nset -eu\nif [ \"${1:-}\" = \"--version\" ]; then\n  printf '%s\\n' 'codex-cli 0.121.0'\n  exit 0\nfi\nprintf '%s\\n' '{\"tokens\":{\"refresh_token\":\"new\"}}' > \"$CODEX_HOME/auth.json\"\n",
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

    #[test]
    fn stage_state_sqlite_thread_copies_and_rewrites_rollout_path() {
        let env = test_env("stage-sqlite-thread");
        let session_id = "019d59ac-aaaa-bbbb-cccc-000000000001";
        let account = "demo--team";
        let managed_home = env.base_home.join(MANAGED_CODEX_HOME_DIR).join(account);

        // Set up shared state_5.sqlite with a threads table and a row.
        std::fs::create_dir_all(env.state_sqlite_file.parent().expect("parent")).expect("mkdir");
        {
            let conn =
                rusqlite::Connection::open(&env.state_sqlite_file).expect("open shared sqlite");
            conn.execute_batch(
                "CREATE TABLE threads (
                    id TEXT PRIMARY KEY,
                    rollout_path TEXT,
                    title TEXT
                )",
            )
            .expect("create table");
            let shared_rollout = format!(
                "{}/sessions/2026/04/05/rollout-{session_id}.jsonl",
                env.shared_codex_dir.display()
            );
            conn.execute(
                "INSERT INTO threads (id, rollout_path, title) VALUES (?1, ?2, ?3)",
                params![session_id, shared_rollout, "test thread"],
            )
            .expect("insert row");
        }

        // Create managed home with an empty state_5.sqlite.
        std::fs::create_dir_all(&managed_home).expect("mkdir managed");
        // Remove the empty file so rusqlite can create a real database.
        let managed_db = managed_home.join("state_5.sqlite");
        let _ = std::fs::remove_file(&managed_db);

        // Run the staging function.
        stage_state_sqlite_thread_into_managed_home(&env, &managed_home, session_id);

        // Verify the managed sqlite now has the row with rewritten rollout_path.
        let conn = rusqlite::Connection::open(&managed_db).expect("open managed sqlite");
        let (rp, title): (String, String) = conn
            .query_row(
                "SELECT rollout_path, title FROM threads WHERE id = ?1",
                params![session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("query managed thread");

        let expected_prefix = format!("{}/sessions/", managed_home.display());
        assert!(
            rp.starts_with(&expected_prefix),
            "rollout_path should be rewritten to managed home; got: {rp}"
        );
        assert!(
            rp.contains(session_id),
            "rollout_path should contain session_id; got: {rp}"
        );
        assert_eq!(title, "test thread");
    }

    #[test]
    fn stage_all_shared_sessions_copies_files_index_and_threads() {
        let env = test_env("stage-all-shared");
        let account = "demo--team";
        let managed_home = env.base_home.join(MANAGED_CODEX_HOME_DIR).join(account);
        std::fs::create_dir_all(&managed_home).expect("mkdir managed");
        std::fs::create_dir_all(managed_home.join("sessions")).expect("mkdir managed sessions");

        // Create two shared session files with date-based subdirs.
        let session_id_a = "aaaaaaaa-1111-2222-3333-444444444444";
        let session_id_b = "bbbbbbbb-5555-6666-7777-888888888888";
        let shared_sessions = env.shared_codex_dir.join("sessions");
        let file_a = shared_sessions
            .join("2026/04/01")
            .join(format!("rollout-{session_id_a}.jsonl"));
        let file_b = shared_sessions
            .join("2026/04/02")
            .join(format!("rollout-{session_id_b}.jsonl"));
        std::fs::create_dir_all(file_a.parent().expect("parent")).expect("mkdir");
        std::fs::create_dir_all(file_b.parent().expect("parent")).expect("mkdir");
        std::fs::write(&file_a, "{\"id\":\"a\"}\n").expect("write session a");
        std::fs::write(&file_b, "{\"id\":\"b\"}\n").expect("write session b");

        // Create shared session_index.jsonl.
        std::fs::create_dir_all(env.session_index_file.parent().expect("parent")).expect("mkdir");
        std::fs::write(
            &env.session_index_file,
            format!(
                "{{\"id\":\"{session_id_a}\",\"thread_name\":\"a\"}}\n\
                 {{\"id\":\"{session_id_b}\",\"thread_name\":\"b\"}}\n"
            ),
        )
        .expect("write session index");

        // Create shared state_5.sqlite with thread entries.
        {
            let conn = rusqlite::Connection::open(&env.state_sqlite_file).expect("open shared db");
            conn.execute_batch(
                "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, title TEXT)",
            )
            .expect("create table");
            let rp_a = format!(
                "{}/sessions/2026/04/01/rollout-{session_id_a}.jsonl",
                env.shared_codex_dir.display()
            );
            let rp_b = format!(
                "{}/sessions/2026/04/02/rollout-{session_id_b}.jsonl",
                env.shared_codex_dir.display()
            );
            conn.execute(
                "INSERT INTO threads (id, rollout_path, title) VALUES (?1, ?2, ?3)",
                params![session_id_a, rp_a, "thread a"],
            )
            .expect("insert a");
            conn.execute(
                "INSERT INTO threads (id, rollout_path, title) VALUES (?1, ?2, ?3)",
                params![session_id_b, rp_b, "thread b"],
            )
            .expect("insert b");
        }

        // Run the batch staging.
        stage_all_shared_sessions(&env, &managed_home);

        // Verify session files were copied.
        let dest_a = managed_home
            .join("sessions/2026/04/01")
            .join(format!("rollout-{session_id_a}.jsonl"));
        let dest_b = managed_home
            .join("sessions/2026/04/02")
            .join(format!("rollout-{session_id_b}.jsonl"));
        assert!(dest_a.exists(), "session file a should be staged");
        assert!(dest_b.exists(), "session file b should be staged");

        // Verify session_index rows.
        let managed_index = std::fs::read_to_string(managed_home.join("session_index.jsonl"))
            .expect("read managed index");
        assert!(
            managed_index.contains(session_id_a),
            "index should contain session a"
        );
        assert!(
            managed_index.contains(session_id_b),
            "index should contain session b"
        );

        // Verify sqlite threads with rewritten rollout_paths.
        let conn = rusqlite::Connection::open(managed_home.join("state_5.sqlite"))
            .expect("open managed db");
        let managed_prefix = format!("{}/sessions/", managed_home.display());
        for (sid, expected_title) in [(session_id_a, "thread a"), (session_id_b, "thread b")] {
            let (rp, title): (String, String) = conn
                .query_row(
                    "SELECT rollout_path, title FROM threads WHERE id = ?1",
                    params![sid],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap_or_else(|_| panic!("thread {sid} should exist in managed db"));
            assert!(
                rp.starts_with(&managed_prefix),
                "rollout_path for {sid} should be rewritten; got: {rp}"
            );
            assert_eq!(title, expected_title);
        }

        // Run again — should be idempotent (no errors, no duplicates).
        stage_all_shared_sessions(&env, &managed_home);
        let managed_index_2 = std::fs::read_to_string(managed_home.join("session_index.jsonl"))
            .expect("read managed index 2");
        let count_a = managed_index_2.matches(session_id_a).count();
        assert_eq!(
            count_a, 1,
            "session a should appear exactly once in index after re-run"
        );
    }

    #[test]
    fn ensure_sqlite_local_file_does_not_create_empty_file() {
        let dir = std::env::temp_dir().join(format!(
            "cdx-sqlite-notempty-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("state_5.sqlite");

        // File does not exist — ensure_sqlite_local_file must NOT create it.
        ensure_sqlite_local_file(&db_path).expect("ensure_sqlite_local_file");
        assert!(
            !db_path.exists(),
            "state_5.sqlite must not be created as an empty file"
        );

        // A 0-byte file already exists — ensure_sqlite_local_file must delete it.
        std::fs::write(&db_path, b"").expect("write empty file");
        assert!(db_path.exists());
        ensure_sqlite_local_file(&db_path).expect("ensure_sqlite_local_file repair");
        assert!(
            !db_path.exists(),
            "0-byte state_5.sqlite must be removed by ensure_sqlite_local_file"
        );

        // A valid (non-empty) file must be left alone.
        std::fs::write(&db_path, b"SQLite format 3").expect("write valid header");
        ensure_sqlite_local_file(&db_path).expect("ensure_sqlite_local_file keep valid");
        assert!(
            db_path.exists(),
            "non-empty state_5.sqlite must be preserved"
        );

        std::fs::remove_dir_all(&dir).ok();
    }
}
