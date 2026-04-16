use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{cliproxy_repo_home, cliproxy_state_home, normalize_lane_key};

pub(super) fn quota_cache_candidate_score(path: &Path) -> (usize, usize, usize) {
    let Ok(contents) = fs::read_to_string(path) else {
        return (0, 0, 0);
    };
    let Ok(value) = serde_json::from_str::<Value>(&contents) else {
        return (0, 0, 0);
    };
    let Some(rows) = value.get("accounts").and_then(Value::as_array) else {
        return (0, 0, 0);
    };
    let lane_rows = rows
        .iter()
        .filter(|row| {
            row.get("lane_key")
                .and_then(Value::as_str)
                .is_some_and(|value| !normalize_lane_key(value).is_empty())
        })
        .count();
    let record_rows = rows
        .iter()
        .filter(|row| row.get("record_key").and_then(Value::as_str).is_some())
        .count();
    (lane_rows, record_rows, rows.len())
}

pub(super) fn autodetect_quota_cache_file() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(state_home) = cliproxy_state_home() {
        candidates.push(state_home.join("logs").join("codex-usage.latest.json"));
    }
    if let Some(repo_home) = cliproxy_repo_home() {
        candidates.push(repo_home.join("logs").join("codex-usage.latest.json"));
    }
    candidates.sort();
    candidates.dedup();
    candidates
        .into_iter()
        .filter(|path| path.exists())
        .max_by(|left, right| {
            quota_cache_candidate_score(left)
                .cmp(&quota_cache_candidate_score(right))
                .then_with(|| {
                    left.metadata()
                        .and_then(|meta| meta.modified())
                        .ok()
                        .cmp(&right.metadata().and_then(|meta| meta.modified()).ok())
                })
        })
}

pub(super) fn quota_cache_file() -> Option<PathBuf> {
    env::var("CODEX_USAGE_CACHE_FILE")
        .ok()
        .map(PathBuf::from)
        .or_else(autodetect_quota_cache_file)
}

pub(super) fn quota_cache_max_age_seconds() -> u64 {
    env::var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(75)
}

pub(super) fn quota_cache_is_fresh(path: &Path) -> bool {
    let max_age = quota_cache_max_age_seconds();
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    let Ok(age) = modified.elapsed() else {
        return false;
    };
    age.as_secs() <= max_age
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_cache_candidate_score_zero_for_missing_file() {
        let path = PathBuf::from("/nonexistent/this/should/not/exist/zz.json");
        assert_eq!(quota_cache_candidate_score(&path), (0, 0, 0));
    }

    #[test]
    fn quota_cache_is_fresh_false_for_missing_path() {
        let path = PathBuf::from("/nonexistent/quota-cache.json");
        assert!(!quota_cache_is_fresh(&path));
    }
}
