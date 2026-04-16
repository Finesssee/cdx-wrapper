use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::Env;

pub(super) fn current_binary() -> Result<PathBuf> {
    std::env::current_exe().context("failed to resolve current executable")
}

pub(super) fn detect_repo_root() -> Result<Option<PathBuf>> {
    if let Ok(value) = env::var("CDX_REPO_DIR") {
        let path = PathBuf::from(value);
        if path.join("Cargo.toml").exists() {
            return Ok(Some(path));
        }
    }
    let exe = current_binary()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    if let Some(parent) = exe.parent()
        && parent
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name == "release" || name == "debug")
        && let Some(target_dir) = parent.parent()
        && target_dir.file_name().and_then(|name| name.to_str()) == Some("target")
        && let Some(repo_root) = target_dir.parent()
        && repo_root.join("Cargo.toml").exists()
    {
        return Ok(Some(repo_root.to_path_buf()));
    }
    let cwd = env::current_dir()?;
    if cwd.join("Cargo.toml").exists() {
        return Ok(Some(cwd));
    }
    Ok(None)
}

pub(super) fn legacy_wrapper_path() -> Result<Option<PathBuf>> {
    let Some(repo_root) = detect_repo_root()? else {
        return Ok(None);
    };
    let path = repo_root.join("bin").join("codex-account");
    if path.exists() {
        Ok(Some(path))
    } else {
        Ok(None)
    }
}

pub(super) fn find_rust_binary(_env: &Env, name: &str) -> Result<PathBuf> {
    if let Some(repo_root) = detect_repo_root()? {
        for candidate in [
            repo_root
                .join("target")
                .join("release")
                .join(binary_name(name)),
            repo_root
                .join("target")
                .join("debug")
                .join(binary_name(name)),
        ] {
            if candidate.exists() {
                return Ok(candidate);
            }
        }
    }
    which::which(name).with_context(|| format!("failed to locate {name}"))
}

pub(super) fn build_release_binaries(repo_root: &Path) -> Result<()> {
    let manifest = repo_root.join("Cargo.toml");
    let cargo = which::which("cargo").context("cargo is required for codex-account install")?;
    let status = Command::new(cargo)
        .arg("build")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("--release")
        .arg("--bin")
        .arg("cdx")
        .arg("--bin")
        .arg("cdxr")
        .arg("--bin")
        .arg("codex-account")
        .arg("--bin")
        .arg("codex-auth")
        .arg("--bin")
        .arg("codex-session")
        .arg("--bin")
        .arg("cdx-panel")
        .arg("--bin")
        .arg("droid-account")
        .status()
        .context("failed to run cargo build for cdx-wrapper")?;
    if !status.success() {
        bail!("cargo build failed during codex-account install");
    }
    Ok(())
}

pub(super) fn detect_bin_dir(base_home: &Path) -> PathBuf {
    env::var("CDX_WRAPPER_BIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_bin_dir(base_home))
}

pub(super) fn default_bin_dir(base_home: &Path) -> PathBuf {
    if let Ok(local_app_data) = env::var("LOCALAPPDATA")
        && !local_app_data.trim().is_empty()
    {
        return PathBuf::from(local_app_data)
            .join("cdx-wrapper")
            .join("bin");
    }
    base_home.join(".local").join("bin")
}

#[cfg(windows)]
pub(super) fn binary_name(name: &str) -> String {
    format!("{name}.exe")
}

#[cfg(not(windows))]
pub(super) fn binary_name(name: &str) -> String {
    name.to_string()
}

pub(super) fn codex_session_binary(env: &Env) -> Result<PathBuf> {
    if let Ok(value) = env::var("CODEX_SESSION_BIN") {
        let path = PathBuf::from(value);
        if path.exists() {
            return Ok(path);
        }
    }
    find_rust_binary(env, "codex-session")
}

pub(super) fn codex_auth_binary(env: &Env) -> Result<PathBuf> {
    if let Ok(value) = env::var("CODEX_AUTH_BIN") {
        let path = PathBuf::from(value);
        if path.exists() {
            return Ok(path);
        }
    }
    find_rust_binary(env, "codex-auth")
}
