pub mod accounts;
pub mod activity;
pub mod app_server_usage;
pub mod cliproxy;
pub mod doctor;
pub mod launch;
pub mod login;
pub mod migration;
pub mod process_usage;
pub mod selector;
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
    pub session_pins_file: PathBuf,
    pub activity_state_file: PathBuf,
    pub process_state_file: PathBuf,
    pub state_sqlite_file: PathBuf,
    pub cliproxy_state_dir: PathBuf,
    pub cliproxy_usage_snapshot: PathBuf,
    pub round_robin_state_file: PathBuf,
}

impl Env {
    pub fn load() -> Self {
        let base_home = default_base_home();
        let shared_codex_dir = base_home.join(".codex");
        let accounts_root = resolve_accounts_root(&base_home);
        let cliproxy_state_dir = resolve_cliproxy_state_dir(&base_home);
        Self {
            base_home: base_home.clone(),
            accounts_root,
            shared_auth_file: shared_codex_dir.join("auth.json"),
            session_index_file: shared_codex_dir.join("session_index.jsonl"),
            session_pins_file: shared_codex_dir
                .join("cache")
                .join("cdx-v2-session-pins.json"),
            activity_state_file: shared_codex_dir.join("cache").join("cdx-v2-activity.json"),
            process_state_file: shared_codex_dir.join("cache").join("cdx-v2-processes.json"),
            state_sqlite_file: shared_codex_dir.join("state_5.sqlite"),
            shared_codex_dir: shared_codex_dir.clone(),
            cliproxy_usage_snapshot: cliproxy_state_dir
                .join("logs")
                .join("codex-usage.latest.json"),
            cliproxy_state_dir: cliproxy_state_dir.clone(),
            round_robin_state_file: shared_codex_dir
                .join("cache")
                .join("cdx-v2-round-robin.json"),
        }
    }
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

fn resolve_cliproxy_state_dir(base_home: &Path) -> PathBuf {
    if let Ok(value) = std::env::var("CLIPROXY_STATE_HOME") {
        let root = PathBuf::from(value);
        if !root.as_os_str().is_empty() {
            return root;
        }
    }

    let local_state = base_home.join("cli-proxy-plus");
    if local_state.exists() {
        return local_state;
    }

    shared_fsos_path("cli-proxy-plus").unwrap_or(local_state)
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

    #[test]
    fn resolve_cliproxy_state_dir_prefers_explicit_env() {
        let base = temp_base("env-state");
        let explicit = base.join("explicit-state");
        unsafe {
            std::env::set_var("CLIPROXY_STATE_HOME", &explicit);
        }
        let got = resolve_cliproxy_state_dir(&base);
        unsafe {
            std::env::remove_var("CLIPROXY_STATE_HOME");
        }
        assert_eq!(got, explicit);
    }

    #[test]
    fn resolve_cliproxy_state_dir_prefers_local_state_when_present() {
        let base = temp_base("local-state");
        let local = base.join("cli-proxy-plus");
        std::fs::create_dir_all(&local).expect("create local state root");
        let got = resolve_cliproxy_state_dir(&base);
        assert_eq!(got, local);
    }
}
