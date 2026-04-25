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

pub(super) fn share_dir_candidates(base_home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(value) = env::var("CDX_WRAPPER_SHARE_DIR")
        && !value.trim().is_empty()
    {
        out.push(PathBuf::from(value));
    }
    if let Ok(exe) = current_binary()
        && let Some(parent) = exe.parent()
    {
        let exe_dir = parent
            .canonicalize()
            .unwrap_or_else(|_| parent.to_path_buf());
        if let Some(up) = exe_dir.parent() {
            out.push(up.join("share").join("cdx-wrapper"));
        }
        out.push(exe_dir.join("share").join("cdx-wrapper"));
    }
    if let Ok(value) = env::var("CDX_WRAPPER_BIN_DIR")
        && !value.trim().is_empty()
    {
        let bin_dir = PathBuf::from(value);
        if let Some(up) = bin_dir.parent() {
            out.push(up.join("share").join("cdx-wrapper"));
        }
    }
    out.push(base_home.join(".local").join("share").join("cdx-wrapper"));
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| seen.insert(p.clone()));
    out
}

pub(super) fn legacy_wrapper_path() -> Result<Option<PathBuf>> {
    if let Ok(value) = env::var("CDX_WRAPPER_LEGACY_BIN")
        && !value.trim().is_empty()
    {
        let path = PathBuf::from(value);
        if path.exists() {
            return Ok(Some(path));
        }
    }
    if let Ok(value) = env::var("CDX_WRAPPER_LEGACY_DIR")
        && !value.trim().is_empty()
    {
        let path = PathBuf::from(value).join("codex-account");
        if path.exists() {
            return Ok(Some(path));
        }
    }
    let base_home = env::var_os("REAL_HOME")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    for share in share_dir_candidates(&base_home) {
        let path = share.join("legacy").join("codex-account");
        if path.exists() {
            return Ok(Some(path));
        }
    }
    if let Some(repo_root) = detect_repo_root()? {
        let path = repo_root.join("bin").join("codex-account");
        if path.exists() {
            return Ok(Some(path));
        }
    }
    // Final fallback: extract the embedded legacy bundle into a user cache dir.
    // This is what keeps the wrapper working when the binary has been copied
    // away from its sibling `share/cdx-wrapper/legacy/` directory.
    match super::legacy_bundle::extract_embedded_legacy() {
        Ok(path) => Ok(Some(path)),
        Err(err) => {
            eprintln!("warning: failed to materialize embedded legacy bundle: {err:#}");
            Ok(None)
        }
    }
}

pub(super) fn find_rust_binary(_env: &Env, name: &str) -> Result<PathBuf> {
    let file = binary_name(name);
    if let Ok(exe) = current_binary()
        && let Some(parent) = exe.parent()
    {
        let candidate = parent.join(&file);
        if candidate.exists() && candidate != exe {
            return Ok(candidate);
        }
    }
    if let Ok(value) = env::var("CDX_WRAPPER_BIN_DIR")
        && !value.trim().is_empty()
    {
        let candidate = PathBuf::from(value).join(&file);
        if candidate.exists() {
            return Ok(candidate);
        }
    }
    if let Some(repo_root) = detect_repo_root()? {
        for candidate in [
            repo_root.join("target").join("release").join(&file),
            repo_root.join("target").join("debug").join(&file),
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
        .arg("cdxlogin")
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Mutex;

    /// Serialises env-var mutations across parallel tests so that tests
    /// which read/write `LOCALAPPDATA` do not race with each other.
    static TEST_ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    #[cfg(windows)]
    fn binary_name_adds_exe_on_windows() {
        assert_eq!(binary_name("codex"), "codex.exe");
        assert_eq!(binary_name("cdx-panel"), "cdx-panel.exe");
    }

    #[test]
    #[cfg(not(windows))]
    fn binary_name_is_bare_on_unix() {
        assert_eq!(binary_name("codex"), "codex");
        assert_eq!(binary_name("cdx-panel"), "cdx-panel");
    }

    #[test]
    fn default_bin_dir_uses_local_appdata_when_set() {
        let _lock = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("LOCALAPPDATA").ok();
        unsafe {
            std::env::set_var("LOCALAPPDATA", "/tmp/laDir");
        }
        let base = PathBuf::from("/home/alice");
        let dir = default_bin_dir(&base);
        assert_eq!(dir, PathBuf::from("/tmp/laDir/cdx-wrapper/bin"));
        unsafe {
            match prev {
                Some(v) => std::env::set_var("LOCALAPPDATA", v),
                None => std::env::remove_var("LOCALAPPDATA"),
            }
        }
    }

    #[test]
    fn default_bin_dir_falls_back_to_base_home_local_bin_when_unset() {
        let _lock = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("LOCALAPPDATA").ok();
        unsafe {
            std::env::remove_var("LOCALAPPDATA");
        }
        let base = PathBuf::from("/home/alice");
        let dir = default_bin_dir(&base);
        assert_eq!(dir, PathBuf::from("/home/alice/.local/bin"));
        unsafe {
            match prev {
                Some(v) => std::env::set_var("LOCALAPPDATA", v),
                None => std::env::remove_var("LOCALAPPDATA"),
            }
        }
    }

    #[test]
    fn default_bin_dir_treats_whitespace_only_localappdata_as_unset() {
        let _lock = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("LOCALAPPDATA").ok();
        unsafe {
            std::env::set_var("LOCALAPPDATA", "   ");
        }
        let base = PathBuf::from("/home/alice");
        let dir = default_bin_dir(&base);
        assert_eq!(dir, PathBuf::from("/home/alice/.local/bin"));
        unsafe {
            match prev {
                Some(v) => std::env::set_var("LOCALAPPDATA", v),
                None => std::env::remove_var("LOCALAPPDATA"),
            }
        }
    }
}
