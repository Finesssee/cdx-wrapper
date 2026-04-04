pub mod accounts;
pub mod cliproxy;
pub mod launch;
pub mod selector;
pub mod sessions;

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
    pub state_sqlite_file: PathBuf,
    pub cliproxy_state_dir: PathBuf,
    pub cliproxy_usage_snapshot: PathBuf,
    pub round_robin_state_file: PathBuf,
}

impl Env {
    pub fn load() -> Self {
        let base_home = default_base_home();
        let shared_codex_dir = base_home.join(".codex");
        let cliproxy_state_dir = std::env::var("CLIPROXY_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| base_home.join("cli-proxy-plus"));
        Self {
            base_home: base_home.clone(),
            accounts_root: base_home.join(".codex-accounts"),
            shared_auth_file: shared_codex_dir.join("auth.json"),
            session_index_file: shared_codex_dir.join("session_index.jsonl"),
            state_sqlite_file: shared_codex_dir.join("state_5.sqlite"),
            shared_codex_dir: shared_codex_dir.clone(),
            cliproxy_usage_snapshot: cliproxy_state_dir.join("logs").join("codex-usage.latest.json"),
            cliproxy_state_dir: cliproxy_state_dir.clone(),
            round_robin_state_file: shared_codex_dir.join("cache").join("cdx-v2-round-robin.json"),
        }
    }
}

pub fn ensure_parent(path: &PathBuf) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}
