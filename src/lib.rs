use anyhow::{Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

pub mod app_server;
pub mod atomic_write;
pub mod errors;
pub mod provider_env;
pub mod shell_init;
pub mod v2;

pub use shell_init::codex_shell_init;

#[cfg(test)]
pub(crate) static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShellKind {
    Bash,
    Zsh,
    PowerShell,
}

impl ShellKind {
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "bash" => Ok(Self::Bash),
            "zsh" => Ok(Self::Zsh),
            "powershell" | "pwsh" | "ps1" => Ok(Self::PowerShell),
            other => bail!("unsupported shell: {other}"),
        }
    }
}

pub fn default_base_home() -> PathBuf {
    if let Ok(value) = std::env::var("CODEX_BASE_HOME") {
        return canonical_or_original(PathBuf::from(value));
    }
    if let Ok(value) = std::env::var("REAL_HOME") {
        return canonical_or_original(PathBuf::from(value));
    }
    if let Ok(value) = std::env::var("USERPROFILE")
        && !value.trim().is_empty()
    {
        return canonical_or_original(PathBuf::from(value));
    }
    if let (Ok(drive), Ok(path)) = (std::env::var("HOMEDRIVE"), std::env::var("HOMEPATH")) {
        let combined = format!("{drive}{path}");
        if !combined.trim().is_empty() {
            return canonical_or_original(PathBuf::from(combined));
        }
    }
    if let Ok(value) = std::env::var("HOME") {
        return canonical_or_original(PathBuf::from(value));
    }
    PathBuf::from(".")
}

fn canonical_or_original(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or(path)
}

fn executable_file(path: &Path) -> bool {
    path.is_file()
}

pub fn ensure_owner_only_file(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let mut perms = fs::metadata(path)?.permissions();
        perms.set_mode(0o600);
        fs::set_permissions(path, perms)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn known_wrapper_codex_path(path: &Path) -> bool {
    matches!(
        path.to_str(),
        Some("/home/fsos/.local/bin/codex")
            | Some("/usr/local/bin/codex")
            | Some("/home/linuxbrew/.linuxbrew/bin/codex")
    )
}

fn known_mise_managed_codex_path(path: &Path) -> bool {
    path.to_string_lossy().contains("/mise/installs/node/")
}

fn preferred_npm_global_codex() -> Option<PathBuf> {
    let mut candidates = vec![
        default_base_home()
            .join(".npm-global")
            .join("bin")
            .join("codex"),
    ];
    if let Ok(home) = std::env::var("HOME") {
        let candidate = canonical_or_original(PathBuf::from(home).join(".npm-global/bin/codex"));
        if !candidates.iter().any(|existing| existing == &candidate) {
            candidates.push(candidate);
        }
    }

    candidates.into_iter().find(|path| executable_file(path))
}

pub fn resolve_real_codex_bin() -> Option<PathBuf> {
    let npm_global = preferred_npm_global_codex();

    if let Ok(candidate) = std::env::var("REAL_CODEX_BIN") {
        let path = canonical_or_original(PathBuf::from(candidate));
        if executable_file(&path) && !known_wrapper_codex_path(&path) {
            if known_mise_managed_codex_path(&path)
                && let Some(npm_global) = npm_global.clone()
            {
                return Some(npm_global);
            }
            return Some(path);
        }
    }

    if let Some(npm_global) = npm_global {
        return Some(npm_global);
    }

    if let Ok(mise) = which::which("mise") {
        let output = Command::new(mise).arg("where").arg("node").output().ok()?;
        if output.status.success() {
            let node_root = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !node_root.is_empty() {
                let candidate =
                    canonical_or_original(PathBuf::from(node_root).join("bin").join("codex"));
                if executable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    if let Ok(path) = which::which("codex") {
        let path = canonical_or_original(path);
        if executable_file(&path) && !known_wrapper_codex_path(&path) {
            return Some(path);
        }
    }

    let fallback = PathBuf::from("/bin/codex");
    if executable_file(&fallback) {
        return Some(fallback);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        std::env::temp_dir().join(format!("cdx-lib-{name}-{nonce}"))
    }

    #[cfg(unix)]
    fn write_executable(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, "#!/bin/sh\nexit 0\n").expect("write");
        let mut perms = fs::metadata(path).expect("stat").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }

    #[test]
    #[cfg(unix)]
    fn resolve_real_codex_bin_prefers_npm_global_over_mise_override() {
        let _guard = crate::TEST_ENV_LOCK.lock().expect("env lock");
        let home = temp_dir("prefer-npm-global");
        let npm_global = home.join(".npm-global/bin/codex");
        let mise_codex = home.join(
            ".local/share/mise/installs/node/25.8.0/lib/node_modules/@openai/codex/bin/codex",
        );
        write_executable(&npm_global);
        write_executable(&mise_codex);

        unsafe {
            std::env::set_var("REAL_HOME", &home);
            std::env::set_var("HOME", &home);
            std::env::set_var("REAL_CODEX_BIN", &mise_codex);
        }
        let resolved = resolve_real_codex_bin();
        unsafe {
            std::env::remove_var("REAL_HOME");
            std::env::remove_var("HOME");
            std::env::remove_var("REAL_CODEX_BIN");
        }

        assert_eq!(resolved, Some(canonical_or_original(npm_global)));
    }

    #[test]
    #[cfg(unix)]
    fn resolve_real_codex_bin_keeps_explicit_non_mise_override() {
        let _guard = crate::TEST_ENV_LOCK.lock().expect("env lock");
        let home = temp_dir("keep-explicit");
        let npm_global = home.join(".npm-global/bin/codex");
        let custom_codex = home.join("custom/bin/codex");
        write_executable(&npm_global);
        write_executable(&custom_codex);

        unsafe {
            std::env::set_var("REAL_HOME", &home);
            std::env::set_var("HOME", &home);
            std::env::set_var("REAL_CODEX_BIN", &custom_codex);
        }
        let resolved = resolve_real_codex_bin();
        unsafe {
            std::env::remove_var("REAL_HOME");
            std::env::remove_var("HOME");
            std::env::remove_var("REAL_CODEX_BIN");
        }

        assert_eq!(resolved, Some(canonical_or_original(custom_codex)));
    }
}
