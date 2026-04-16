//! Discovery helpers for the `codex-usage` snapshot file written by
//! cli-proxy-plus. These functions are pure path search / scoring logic
//! pulled out of `cdx-panel.rs` to keep the main binary focused on the
//! TUI event loop and rendering.

use std::path::{Path, PathBuf};

use cdx_wrapper::default_base_home;
use serde_json::Value;

pub(super) fn cliproxy_repo_home() -> Option<PathBuf> {
    let base_home = default_base_home();
    let candidates = [
        std::env::var("CLIPROXY_REPO_HOME").ok().map(PathBuf::from),
        std::env::var("CLIPROXY_HOME").ok().map(PathBuf::from),
        Some(base_home.join("Developer").join("cli-proxy-plus")),
        Some(base_home.join("cli-proxy-plus")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if candidate.join("codex-usage").exists() {
            return Some(candidate.canonicalize().unwrap_or(candidate));
        }
    }
    None
}

pub(super) fn cliproxy_state_home() -> Option<PathBuf> {
    let base_home = default_base_home();
    let candidates = [
        std::env::var("CLIPROXY_STATE_HOME").ok().map(PathBuf::from),
        std::env::var("CLIPROXY_HOME").ok().map(PathBuf::from),
        Some(base_home.join("cli-proxy-plus")),
        Some(base_home.join("Developer").join("cli-proxy-plus")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if candidate.join("logs").exists() || candidate.join("auths").exists() {
            return Some(candidate.canonicalize().unwrap_or(candidate));
        }
    }
    None
}

/// Rank a candidate `codex-usage.latest.json` file so a partial /
/// legacy snapshot loses to a fresh one that has `lane_key` +
/// `record_key` populated on every row.
fn quota_cache_candidate_score(path: &Path) -> (usize, usize, usize) {
    let Ok(contents) = std::fs::read_to_string(path) else {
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
        .filter(|row| row.get("lane_key").and_then(Value::as_str).is_some())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_cache_candidate_score_prefers_populated_rows() {
        let dir = std::env::temp_dir().join(format!(
            "cdx-panel-qc-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let full = dir.join("full.json");
        let legacy = dir.join("legacy.json");
        std::fs::write(
            &full,
            r#"{"accounts":[{"lane_key":"plus","record_key":"a"},{"lane_key":"pro","record_key":"b"}]}"#,
        )
        .unwrap();
        std::fs::write(&legacy, r#"{"accounts":[{},{}]}"#).unwrap();

        assert!(quota_cache_candidate_score(&full) > quota_cache_candidate_score(&legacy));
    }

    #[test]
    fn quota_cache_candidate_score_handles_unreadable_or_invalid() {
        let missing = std::path::PathBuf::from("/definitely/not/here.json");
        assert_eq!(quota_cache_candidate_score(&missing), (0, 0, 0));
    }
}
