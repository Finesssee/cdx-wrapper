use std::env;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, anyhow, bail};

use cdx_wrapper::resolve_real_codex_bin;

use super::Env;
use super::account_home::{
    ensure_account_shell_bashrc, ensure_account_shell_zdotdir, ensure_shared_config,
    ensure_shared_runtime_home, preferred_interactive_shell,
};
use super::accounts::resolve_account;
use super::binaries::{
    binary_name, codex_auth_binary, codex_session_binary, current_binary, detect_repo_root,
    find_rust_binary, legacy_wrapper_path,
};
use super::launch;
use super::markers::set_marker;
use super::picker_interactive::pick_account_interactive;
use super::quota_cache::quota_cache_file;
use super::state::ensure_home;
use super::tool_paths::{quota_tool, usage_tool};
pub(super) fn run_pick(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let _ = launch::maybe_start_quota_prewarm(env);
    let account = pick_account_interactive(env)?;
    launch::run_codex_command(env, &account, None, true, &args)
}

pub(super) fn run_repick_resume(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let _ = launch::maybe_start_quota_prewarm(env);
    let account = pick_account_interactive(env)?;
    launch::run_resume(env, &account, args)
}

pub(super) fn run_shell(env: &Env, account: &str) -> Result<ExitCode> {
    let resolved = resolve_account(env, account)?;
    ensure_home(env, &resolved)?;
    ensure_shared_config(env, &resolved)?;
    ensure_shared_runtime_home(env, &resolved)?;
    set_marker(&env.active_account_file, &resolved)?;
    set_marker(&env.touched_account_file, &resolved)?;
    let shell = preferred_interactive_shell()?;
    let home_dir = env.account_home(&resolved);

    match shell.as_str() {
        "zsh" => {
            let zdotdir = ensure_account_shell_zdotdir(env, &resolved)?;
            let mut command = Command::new(which::which("zsh")?);
            command.arg("-i");
            command.env("HOME", &home_dir);
            command.env("REAL_HOME", &env.base_home);
            command.env("ZDOTDIR", zdotdir);
            command.env("XDG_CONFIG_HOME", env.base_home.join(".config"));
            command.env("GH_CONFIG_DIR", env.base_home.join(".config/gh"));
            command.env("HISTFILE", home_dir.join(".zsh_history"));
            command.env("XDG_CACHE_HOME", env.base_home.join(".cache"));
            command.env("XDG_DATA_HOME", env.base_home.join(".local/share"));
            command.env("XDG_STATE_HOME", env.base_home.join(".local/state"));
            if let Ok(sock) = env::var("SSH_AUTH_SOCK") {
                command.env("SSH_AUTH_SOCK", sock);
            }
            let status = command.status()?;
            Ok(super::exit_code(status.code()))
        }
        "bash" => {
            let rcfile = ensure_account_shell_bashrc(env, &resolved)?;
            let mut command = Command::new(which::which("bash")?);
            command.arg("--rcfile").arg(rcfile).arg("-i");
            command.env("HOME", &home_dir);
            command.env("REAL_HOME", &env.base_home);
            command.env("XDG_CONFIG_HOME", env.base_home.join(".config"));
            command.env("GH_CONFIG_DIR", env.base_home.join(".config/gh"));
            command.env("HISTFILE", home_dir.join(".bash_history"));
            command.env("XDG_CACHE_HOME", env.base_home.join(".cache"));
            command.env("XDG_DATA_HOME", env.base_home.join(".local/share"));
            command.env("XDG_STATE_HOME", env.base_home.join(".local/state"));
            if let Ok(sock) = env::var("SSH_AUTH_SOCK") {
                command.env("SSH_AUTH_SOCK", sock);
            }
            let status = command.status()?;
            Ok(super::exit_code(status.code()))
        }
        "pwsh" | "powershell" => {
            let shell_bin = which::which(&shell)?;
            let mut command = Command::new(shell_bin);
            command.arg("-NoLogo");
            command.env("HOME", &home_dir);
            command.env("REAL_HOME", &env.base_home);
            command.env("USERPROFILE", &home_dir);
            command.env("APPDATA", home_dir.join("AppData/Roaming"));
            command.env("LOCALAPPDATA", home_dir.join("AppData/Local"));
            command.env("XDG_CONFIG_HOME", env.base_home.join(".config"));
            command.env("XDG_CACHE_HOME", env.base_home.join(".cache"));
            command.env("XDG_DATA_HOME", env.base_home.join(".local/share"));
            command.env("XDG_STATE_HOME", env.base_home.join(".local/state"));
            command.env("GH_CONFIG_DIR", env.base_home.join(".config/gh"));
            if let Ok(sock) = env::var("SSH_AUTH_SOCK") {
                command.env("SSH_AUTH_SOCK", sock);
            }
            let status = command.status()?;
            Ok(super::exit_code(status.code()))
        }
        other => bail!("unsupported shell {other}"),
    }
}

pub(super) fn run_sessions(env: &Env, account: Option<&str>) -> Result<ExitCode> {
    let mut args = vec![OsString::from("sessions")];
    if let Some(account) = account {
        let resolved = resolve_account(env, account)?;
        set_marker(&env.touched_account_file, &resolved)?;
        args.push(OsString::from(resolved));
    }
    fallback_to_legacy(env, args)
}

pub(super) fn run_panel(env: &Env) -> Result<ExitCode> {
    let panel = find_panel_binary(env)?;
    let status = Command::new(panel)
        .arg(wrapper_binary_for_panel(env)?)
        .status()
        .context("failed to launch cdx-panel")?;
    Ok(super::exit_code(status.code()))
}

pub(super) fn wrapper_binary_for_panel(env: &Env) -> Result<PathBuf> {
    let current = current_binary()?;
    if current.file_name().and_then(|name| name.to_str()) == Some("codex-account") {
        Ok(current)
    } else {
        find_rust_binary(env, "codex-account")
    }
}

pub(super) fn find_panel_binary(_env: &Env) -> Result<PathBuf> {
    if let Ok(value) = env::var("CODEX_PANEL_BIN") {
        let path = PathBuf::from(value);
        if path.exists() {
            return Ok(path);
        }
    }
    if let Some(repo_root) = detect_repo_root()? {
        for candidate in [
            repo_root
                .join("target")
                .join("release")
                .join(binary_name("cdx-panel")),
            repo_root
                .join("target")
                .join("debug")
                .join(binary_name("cdx-panel")),
            repo_root.join("bin").join("cdx-panel"),
        ] {
            if candidate.exists() {
                return Ok(candidate);
            }
        }
    }
    which::which("cdx-panel").context("failed to locate cdx-panel")
}

pub(super) fn fallback_to_legacy(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let legacy = legacy_wrapper_path()?
        .ok_or_else(|| anyhow!("legacy codex-account script not found for fallback"))?;
    let mut command = Command::new(legacy);
    command.args(args);
    command.env("REAL_HOME", &env.base_home);
    if let Some(real_codex) = resolve_real_codex_bin() {
        command.env("REAL_CODEX_BIN", real_codex);
    }
    if env::var_os("CODEX_SESSION_BIN").is_none()
        && let Ok(path) = codex_session_binary(env)
    {
        command.env("CODEX_SESSION_BIN", path);
    }
    if env::var_os("CODEX_AUTH_BIN").is_none()
        && let Ok(path) = codex_auth_binary(env)
    {
        command.env("CODEX_AUTH_BIN", path);
    }
    if env::var_os("CODEX_PANEL_BIN").is_none()
        && let Ok(path) = find_panel_binary(env)
    {
        command.env("CODEX_PANEL_BIN", path);
    }
    if env::var_os("CODEX_QUOTA_TOOL").is_none()
        && let Some(path) = quota_tool()
    {
        command.env("CODEX_QUOTA_TOOL", path);
    }
    if env::var_os("CODEX_USAGE_CACHE_FILE").is_none()
        && let Some(path) = quota_cache_file()
    {
        command.env("CODEX_USAGE_CACHE_FILE", path);
    }
    if env::var_os("AI_USAGE_TOOL").is_none()
        && let Some(path) = usage_tool(false)
    {
        command.env("AI_USAGE_TOOL", path);
    }
    if env::var_os("AI_USAGE_LIVE_TOOL").is_none()
        && let Some(path) = usage_tool(true)
    {
        command.env("AI_USAGE_LIVE_TOOL", path);
    }
    let status = command.status()?;
    Ok(super::exit_code(status.code()))
}
