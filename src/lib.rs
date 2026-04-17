use anyhow::{Result, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub mod app_server;
pub mod atomic_write;
pub mod errors;
pub mod provider_env;
pub mod runtime_health;
pub mod session;
pub mod shell_init;
pub mod v2;

pub use shell_init::{codex_shell_init, droid_shell_init};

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
        use std::os::unix::fs::PermissionsExt;

        let mut perms = fs::metadata(path)?.permissions();
        perms.set_mode(0o600);
        fs::set_permissions(path, perms)?;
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

pub fn resolve_real_codex_bin() -> Option<PathBuf> {
    if let Ok(candidate) = std::env::var("REAL_CODEX_BIN") {
        let path = canonical_or_original(PathBuf::from(candidate));
        if executable_file(&path) && !known_wrapper_codex_path(&path) {
            return Some(path);
        }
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
