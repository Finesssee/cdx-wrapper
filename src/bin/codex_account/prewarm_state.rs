use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;

use super::Env;
use super::dto::{QuotaPrewarmState, RuntimeCleanupState};
use super::launch::parse_rfc3339_utc;

pub(super) fn quota_prewarm_cooldown_seconds() -> i64 {
    env::var("CODEX_QUOTA_PREWARM_COOLDOWN_SECONDS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(20)
}

pub(super) fn runtime_cleanup_cooldown_seconds() -> i64 {
    env::var("CODEX_RUNTIME_CLEANUP_COOLDOWN_SECONDS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(45)
}

pub(super) fn quota_prewarm_state_path(env: &Env) -> PathBuf {
    env.global_cache_dir.join("quota-prewarm.json")
}

pub(super) fn runtime_cleanup_state_path(env: &Env) -> PathBuf {
    env.global_cache_dir.join("runtime-cleanup.json")
}

pub(super) fn load_quota_prewarm_state(path: &Path) -> Option<QuotaPrewarmState> {
    let contents = fs::read_to_string(path).ok()?;
    serde_json::from_str(&contents).ok()
}

pub(super) fn load_runtime_cleanup_state(path: &Path) -> Option<RuntimeCleanupState> {
    let contents = fs::read_to_string(path).ok()?;
    serde_json::from_str(&contents).ok()
}

pub(super) fn quota_prewarm_recent(path: &Path) -> bool {
    let Some(state) = load_quota_prewarm_state(path) else {
        return false;
    };
    let Some(started_at) = parse_rfc3339_utc(&state.started_at) else {
        return false;
    };
    Utc::now()
        .signed_duration_since(started_at)
        .num_seconds()
        .max(0)
        < quota_prewarm_cooldown_seconds()
}

pub(super) fn runtime_cleanup_recent(path: &Path) -> bool {
    let Some(state) = load_runtime_cleanup_state(path) else {
        return false;
    };
    let Some(started_at) = parse_rfc3339_utc(&state.started_at) else {
        return false;
    };
    Utc::now()
        .signed_duration_since(started_at)
        .num_seconds()
        .max(0)
        < runtime_cleanup_cooldown_seconds()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_helpers_false_for_missing_path() {
        let path = PathBuf::from("/nonexistent/prewarm-state-z.json");
        assert!(!quota_prewarm_recent(&path));
        assert!(!runtime_cleanup_recent(&path));
    }
}
