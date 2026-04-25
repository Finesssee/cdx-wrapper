pub mod accounts;
pub mod app_server_usage;
pub mod desktop;
pub mod doctor;
pub mod launch;
pub mod login;
pub mod migration;
pub mod sessions;
pub mod usage;

use std::fs;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Result;

use crate::default_base_home;

#[derive(Clone, Debug)]
pub struct Env {
    pub base_home: PathBuf,
    pub accounts_root: PathBuf,
    pub shared_codex_dir: PathBuf,
    pub shared_auth_file: PathBuf,
    pub session_index_file: PathBuf,
}

impl Env {
    pub fn load() -> Self {
        let base_home = default_base_home();
        let shared_codex_dir = resolve_cli_codex_home(&base_home);
        let accounts_root = resolve_accounts_root(&base_home);
        Self {
            base_home: base_home.clone(),
            accounts_root,
            shared_auth_file: shared_codex_dir.join("auth.json"),
            session_index_file: shared_codex_dir.join("session_index.jsonl"),
            shared_codex_dir: shared_codex_dir.clone(),
        }
    }
}

fn resolve_cli_codex_home(base_home: &Path) -> PathBuf {
    if let Ok(value) = std::env::var("CDX_CODEX_HOME") {
        let home = PathBuf::from(value);
        if !home.as_os_str().is_empty() {
            return home;
        }
    }
    base_home.join(".codex-cli")
}

fn resolve_accounts_root(base_home: &Path) -> PathBuf {
    if let Ok(value) = std::env::var("CODEX_ACCOUNT_ROOT") {
        let root = PathBuf::from(value);
        if !root.as_os_str().is_empty() {
            return root;
        }
    }

    let local_root = base_home.join(".codex-accounts");
    if local_root.exists() {
        return local_root;
    }

    shared_fsos_path(".codex-accounts").unwrap_or(local_root)
}

fn shared_fsos_path(suffix: &str) -> Option<PathBuf> {
    let shared_home = Path::new("/home/fsos");
    if !shared_home.exists() {
        return None;
    }
    let candidate = shared_home.join(suffix);
    if !candidate.exists() {
        return None;
    }
    fs::read_dir(&candidate).ok()?;
    Some(candidate)
}

pub fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_base(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        std::env::temp_dir().join(format!("cdx-v2-env-{name}-{nonce}"))
    }

    #[test]
    fn resolve_accounts_root_prefers_explicit_env() {
        let base = temp_base("env-root");
        let explicit = base.join("explicit-accounts");
        unsafe {
            std::env::set_var("CODEX_ACCOUNT_ROOT", &explicit);
        }
        let got = resolve_accounts_root(&base);
        unsafe {
            std::env::remove_var("CODEX_ACCOUNT_ROOT");
        }
        assert_eq!(got, explicit);
    }

    #[test]
    fn resolve_accounts_root_prefers_local_root_when_present() {
        let base = temp_base("local-root");
        let local = base.join(".codex-accounts");
        std::fs::create_dir_all(&local).expect("create local accounts root");
        let got = resolve_accounts_root(&base);
        assert_eq!(got, local);
    }
}
