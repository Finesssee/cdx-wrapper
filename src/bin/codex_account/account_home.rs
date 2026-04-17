use std::fs;
use std::path::PathBuf;

use anyhow::{Result, bail};

use super::Env;
use super::install::symlink_path;
use super::symlinks::{
    ensure_optional_shared_dir_link, ensure_optional_shared_file_link, ensure_shared_dir_link,
    ensure_shared_file_link,
};

pub(super) fn ensure_shared_config(env: &Env, account: &str) -> Result<()> {
    let home_dir = env.account_home(account);
    let account_codex_dir = home_dir.join(".codex");
    fs::create_dir_all(&account_codex_dir)?;
    fs::create_dir_all(&env.global_codex_dir)?;

    let global_models_cache = env.global_codex_dir.join("models_cache.json");
    let global_version = env.global_codex_dir.join("version.json");
    let global_personality_migration = env.global_codex_dir.join(".personality_migration");
    let global_skills = env.global_codex_dir.join("skills");
    let global_memories = env.global_codex_dir.join("memories");
    let global_rules = env.global_codex_dir.join("rules");
    let global_vendor_imports = env.global_codex_dir.join("vendor_imports");

    ensure_shared_file_link(
        &account_codex_dir.join("config.toml"),
        &env.global_config_file,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join("AGENTS.md"),
        &env.global_agents_file,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join("models_cache.json"),
        &global_models_cache,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join("version.json"),
        &global_version,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join(".personality_migration"),
        &global_personality_migration,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join("history.jsonl"),
        &env.global_history_file,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join("session_index.jsonl"),
        &env.global_session_index_file,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join("state_5.sqlite"),
        &env.global_state_sqlite_file,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("skills"),
        &global_skills,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("memories"),
        &global_memories,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("rules"),
        &global_rules,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("vendor_imports"),
        &global_vendor_imports,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("cache"),
        &env.global_cache_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("log"),
        &env.global_log_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("sessions"),
        &env.global_sessions_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("shell_snapshots"),
        &env.global_shell_snapshots_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("sqlite"),
        &env.global_sqlite_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("tmp"),
        &env.global_tmp_dir,
        "account-local",
    )?;
    Ok(())
}

pub(super) fn ensure_shared_runtime_home(env: &Env, account: &str) -> Result<()> {
    let home_dir = env.account_home(account);
    ensure_optional_shared_dir_link(
        &home_dir.join(".config"),
        &env.base_home.join(".config"),
        "account-local",
    )?;
    ensure_optional_shared_dir_link(
        &home_dir.join(".ssh"),
        &env.base_home.join(".ssh"),
        "account-local",
    )?;
    ensure_optional_shared_file_link(
        &home_dir.join(".npmrc"),
        &env.base_home.join(".npmrc"),
        "account-local",
    )?;
    ensure_optional_shared_dir_link(
        &home_dir.join(".acpx"),
        &env.base_home.join(".acpx"),
        "account-local",
    )?;
    fs::create_dir_all(env.base_home.join(".cache"))?;
    fs::create_dir_all(env.base_home.join(".local/share"))?;
    fs::create_dir_all(env.base_home.join(".local/state"))?;
    fs::create_dir_all(home_dir.join(".local"))?;
    ensure_shared_dir_link(
        &home_dir.join(".cache"),
        &env.base_home.join(".cache"),
        "account-local",
    )?;
    ensure_shared_dir_link(
        &home_dir.join(".local/share"),
        &env.base_home.join(".local/share"),
        "account-local",
    )?;
    ensure_shared_dir_link(
        &home_dir.join(".local/state"),
        &env.base_home.join(".local/state"),
        "account-local",
    )?;
    ensure_optional_shared_dir_link(
        &home_dir.join(".npm"),
        &env.base_home.join(".npm"),
        "account-local",
    )?;
    ensure_optional_shared_dir_link(
        &home_dir.join("go"),
        &env.base_home.join("go"),
        "account-local",
    )?;
    Ok(())
}

pub(super) fn preferred_interactive_shell() -> Result<String> {
    #[cfg(windows)]
    {
        if which::which("pwsh").is_ok() {
            return Ok("pwsh".to_string());
        }
        if which::which("powershell").is_ok() {
            return Ok("powershell".to_string());
        }
    }
    if which::which("zsh").is_ok() {
        return Ok("zsh".to_string());
    }
    if which::which("bash").is_ok() {
        return Ok("bash".to_string());
    }
    bail!("could not find a supported interactive shell")
}

pub(super) fn ensure_account_shell_zdotdir(env: &Env, account: &str) -> Result<PathBuf> {
    let home_dir = env.account_home(account);
    let zdotdir = home_dir.join(".cdx-zdotdir");
    let zsh_sessions = home_dir.join(".zsh_sessions");
    fs::create_dir_all(&zdotdir)?;
    fs::create_dir_all(&zsh_sessions)?;
    symlink_path(&zsh_sessions, &zdotdir.join(".zsh_sessions"))?;
    fs::write(
        zdotdir.join(".zshenv"),
        format!(
            "[[ -f \"{}\" ]] && source \"{}\"\nexport HISTFILE=\"{}\"\n",
            env.base_home.join(".zshenv").display(),
            env.base_home.join(".zshenv").display(),
            home_dir.join(".zsh_history").display()
        ),
    )?;
    fs::write(
        zdotdir.join(".zprofile"),
        format!(
            "[[ -f \"{}\" ]] && source \"{}\"\n",
            env.base_home.join(".zprofile").display(),
            env.base_home.join(".zprofile").display()
        ),
    )?;
    fs::write(
        zdotdir.join(".zshrc"),
        format!(
            "[[ -f \"{}\" ]] && source \"{}\"\nexport HISTFILE=\"{}\"\n",
            env.base_home.join(".zshrc").display(),
            env.base_home.join(".zshrc").display(),
            home_dir.join(".zsh_history").display()
        ),
    )?;
    fs::write(
        zdotdir.join(".zlogin"),
        format!(
            "[[ -f \"{}\" ]] && source \"{}\"\n",
            env.base_home.join(".zlogin").display(),
            env.base_home.join(".zlogin").display()
        ),
    )?;
    Ok(zdotdir)
}

pub(super) fn ensure_account_shell_bashrc(env: &Env, account: &str) -> Result<PathBuf> {
    let home_dir = env.account_home(account);
    let rcfile = home_dir.join(".cdx-bashrc");
    fs::write(
        &rcfile,
        format!(
            "[[ -f \"{}\" ]] && source \"{}\"\nexport HISTFILE=\"{}\"\n",
            env.base_home.join(".bashrc").display(),
            env.base_home.join(".bashrc").display(),
            home_dir.join(".bash_history").display()
        ),
    )?;
    Ok(rcfile)
}
