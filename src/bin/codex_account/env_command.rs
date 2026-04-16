use std::env;
use std::process::Command;

use anyhow::Result;
use cdx_wrapper::provider_env::scrub_provider_env;
use cdx_wrapper::resolve_real_codex_bin;

use super::Env;
use super::tool_paths::find_command;

pub(super) fn codex_env_command(env: &Env, account: &str) -> Result<Command> {
    let codex = find_command("codex")?;
    let home_dir = env.account_home(account);
    let mut command = Command::new(codex);
    scrub_provider_env(&mut command);
    if let Some(real_codex) = resolve_real_codex_bin() {
        command.env("REAL_CODEX_BIN", real_codex);
    }
    command.env("HOME", &home_dir);
    command.env("REAL_HOME", &env.base_home);
    command.env(
        "ZDOTDIR",
        env::var("CDX_ZDOTDIR_OVERRIDE").unwrap_or_else(|_| env.base_home.display().to_string()),
    );
    command.env(
        "XDG_CONFIG_HOME",
        env::var("CDX_XDG_CONFIG_HOME_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".config").display().to_string()),
    );
    command.env(
        "GH_CONFIG_DIR",
        env::var("CDX_GH_CONFIG_DIR_OVERRIDE").unwrap_or_else(|_| {
            env.base_home
                .join(".config")
                .join("gh")
                .display()
                .to_string()
        }),
    );
    command.env(
        "HISTFILE",
        env::var("CDX_HISTFILE_OVERRIDE")
            .unwrap_or_else(|_| home_dir.join(".zsh_history").display().to_string()),
    );
    command.env(
        "XDG_CACHE_HOME",
        env::var("CDX_XDG_CACHE_HOME_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".cache").display().to_string()),
    );
    command.env(
        "XDG_DATA_HOME",
        env::var("CDX_XDG_DATA_HOME_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".local/share").display().to_string()),
    );
    command.env(
        "XDG_STATE_HOME",
        env::var("CDX_XDG_STATE_HOME_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".local/state").display().to_string()),
    );
    command.env(
        "GOPATH",
        env::var("CDX_GOPATH_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join("go").display().to_string()),
    );
    command.env(
        "GOCACHE",
        env::var("CDX_GOCACHE_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".cache/go-build").display().to_string()),
    );
    command.env(
        "GOMODCACHE",
        env::var("CDX_GOMODCACHE_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join("go/pkg/mod").display().to_string()),
    );
    command.env(
        "NPM_CONFIG_CACHE",
        env::var("CDX_NPM_CONFIG_CACHE_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".cache/npm").display().to_string()),
    );
    command.env(
        "PLAYWRIGHT_BROWSERS_PATH",
        env::var("CDX_PLAYWRIGHT_BROWSERS_PATH_OVERRIDE").unwrap_or_else(|_| {
            env.base_home
                .join(".cache/ms-playwright")
                .display()
                .to_string()
        }),
    );
    #[cfg(windows)]
    {
        command.env("USERPROFILE", &home_dir);
        command.env(
            "APPDATA",
            env::var("CDX_APPDATA_OVERRIDE").unwrap_or_else(|_| {
                home_dir
                    .join("AppData")
                    .join("Roaming")
                    .display()
                    .to_string()
            }),
        );
        command.env(
            "LOCALAPPDATA",
            env::var("CDX_LOCALAPPDATA_OVERRIDE")
                .unwrap_or_else(|_| home_dir.join("AppData").join("Local").display().to_string()),
        );
    }
    if let Ok(sock) = env::var("SSH_AUTH_SOCK") {
        command.env("SSH_AUTH_SOCK", sock);
    }
    Ok(command)
}
