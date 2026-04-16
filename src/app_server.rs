use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppServerRateWindow {
    pub used_percent: Option<i64>,
    pub remaining_percent: Option<i64>,
    pub window_duration_mins: Option<i64>,
    pub resets_at: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppServerRateLimitSnapshot {
    pub limit_id: Option<String>,
    pub limit_name: Option<String>,
    pub plan_type: Option<String>,
    pub primary: Option<AppServerRateWindow>,
    pub secondary: Option<AppServerRateWindow>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppServerAccountSnapshot {
    pub auth_mode: Option<String>,
    pub email: Option<String>,
    pub plan_type: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppServerThreadSummary {
    pub thread_id: String,
    pub preview: String,
    pub cwd: String,
    pub model_provider: String,
    pub source: String,
    pub status: String,
    pub created_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub latest_turn_id: Option<String>,
    pub total_tokens: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppServerProbeRecord {
    pub version: u32,
    pub source: String,
    pub fetched_at: String,
    pub source_account: String,
    pub identity_key: String,
    pub lane_key: String,
    pub record_key: String,
    pub email: String,
    pub label: String,
    pub account_id: String,
    pub account: Option<AppServerAccountSnapshot>,
    pub rate_limits: Option<AppServerRateLimitSnapshot>,
    pub rate_limits_by_limit_id: BTreeMap<String, AppServerRateLimitSnapshot>,
    pub threads: Vec<AppServerThreadSummary>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppServerInstanceLedger {
    pub version: u32,
    pub source: String,
    pub instance_id: String,
    pub managed: bool,
    pub pid: Option<u32>,
    pub transport: String,
    pub coverage: String,
    pub listen_url: Option<String>,
    pub source_account: String,
    pub identity_key: String,
    pub lane_key: String,
    pub record_key: String,
    pub email: String,
    pub label: String,
    pub started_at: String,
    pub updated_at: String,
    pub exited_at: Option<String>,
    pub account: Option<AppServerAccountSnapshot>,
    pub rate_limits: Option<AppServerRateLimitSnapshot>,
    pub rate_limits_by_limit_id: BTreeMap<String, AppServerRateLimitSnapshot>,
    pub thread_count: u64,
    pub turn_count: u64,
    pub total_tokens: u64,
    pub threads: Vec<AppServerThreadSummary>,
}

pub fn default_cache_dir(base_home: &Path) -> PathBuf {
    if let Ok(value) = std::env::var("CODEX_APP_SERVER_CACHE_DIR") {
        return PathBuf::from(value);
    }
    if let Ok(value) = std::env::var("XDG_CACHE_HOME") {
        return PathBuf::from(value)
            .join("codex-account-tracking")
            .join("app-server");
    }
    base_home
        .join(".cache")
        .join("codex-account-tracking")
        .join("app-server")
}

pub fn probes_dir(base_home: &Path) -> PathBuf {
    default_cache_dir(base_home).join("probes")
}

pub fn instances_dir(base_home: &Path) -> PathBuf {
    default_cache_dir(base_home).join("instances")
}

pub fn probe_path(base_home: &Path, source_account: &str) -> PathBuf {
    probes_dir(base_home).join(format!("{source_account}.v1.json"))
}

pub fn instance_path(base_home: &Path, instance_id: &str) -> PathBuf {
    instances_dir(base_home).join(format!("{instance_id}.v1.json"))
}

pub fn now_rfc3339() -> String {
    Utc::now().to_rfc3339()
}

pub fn load_probe(path: &Path) -> Result<Option<AppServerProbeRecord>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(serde_json::from_str(&text).with_context(|| {
            format!("failed to parse probe {}", path.display())
        })?)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("failed to read {}", path.display())),
    }
}

pub fn write_probe(path: &Path, probe: &AppServerProbeRecord) -> Result<()> {
    write_json(path, probe)
}

pub fn load_instances(base_home: &Path) -> Result<Vec<AppServerInstanceLedger>> {
    let dir = instances_dir(base_home);
    let mut ledgers = Vec::new();
    let Ok(entries) = fs::read_dir(&dir) else {
        return Ok(ledgers);
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                eprintln!(
                    "warning: skipping unreadable ledger entry in {}: {err}",
                    dir.display()
                );
                continue;
            }
        };
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        // A single corrupt or torn ledger must not blank the whole usage view.
        // Warn and move on; callers aggregate across remaining ledgers.
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) => {
                eprintln!(
                    "warning: skipping unreadable ledger {}: {err}",
                    path.display()
                );
                continue;
            }
        };
        match serde_json::from_str::<AppServerInstanceLedger>(&text) {
            Ok(ledger) => ledgers.push(ledger),
            Err(err) => {
                eprintln!(
                    "warning: skipping malformed ledger {}: {err}",
                    path.display()
                );
                continue;
            }
        }
    }
    Ok(ledgers)
}

pub fn write_instance(path: &Path, ledger: &AppServerInstanceLedger) -> Result<()> {
    write_json(path, ledger)
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let nonce = Utc::now().timestamp_nanos_opt().unwrap_or_default();
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("state.json");
    let tmp = path.with_file_name(format!(".{file_name}.tmp-{}-{nonce}", process::id()));
    fs::write(&tmp, format!("{}\n", serde_json::to_string_pretty(value)?))
        .with_context(|| format!("failed to write {}", tmp.display()))?;
    fs::rename(&tmp, path)
        .with_context(|| format!("failed to move {} to {}", tmp.display(), path.display()))?;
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
        let path = std::env::temp_dir().join(format!("cdx-app-server-{name}-{nonce}"));
        fs::create_dir_all(&path).expect("create temp base");
        path
    }

    #[test]
    fn load_instances_skips_invalid_ledgers_without_erroring() {
        let base = temp_base("invalid-ledger");
        let path = instance_path(&base, "broken");
        fs::create_dir_all(path.parent().expect("instances dir")).expect("mkdir");
        fs::write(&path, "{not-json}\n").expect("write invalid ledger");

        // A single malformed ledger must not blank the whole usage view or
        // error out; load_instances should tolerate it and return the
        // successfully-parsed remainder (empty here, since only the bad
        // file exists).
        let ledgers = load_instances(&base).expect("invalid ledger should be skipped");
        assert!(ledgers.is_empty());

        let _ = fs::remove_dir_all(base);
    }
}
