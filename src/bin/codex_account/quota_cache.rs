use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::{Value, json};

use super::Env;
use super::accounts::resolve_account;
use super::cliproxy_usage::{
    cliproxy_quota_summary, cliproxy_usage_account_match_rank, load_all_cliproxy_usage_snapshots,
};
use super::lane_coord::update_metadata_map;
use super::metadata::{
    Metadata, metadata_has_newer_paid_authority, metadata_identity_key, metadata_lane_key,
    metadata_record_key, read_metadata,
};
use super::quota_evidence::{CachedQuotaMatchKind, CachedQuotaSummary, match_kind_is_verified};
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

pub(super) fn parse_remaining_percent(window: Option<&Value>) -> i64 {
    window
        .and_then(|window| window.get("remaining_percent"))
        .and_then(|value| match value {
            Value::Number(number) => number.as_i64(),
            Value::String(text) => text.parse::<i64>().ok(),
            _ => None,
        })
        .unwrap_or(-1)
}

pub(super) fn parse_reset_at(window: Option<&Value>) -> Option<String> {
    window
        .and_then(|window| window.get("reset_at"))
        .and_then(Value::as_str)
        .map(|value| value.to_string())
        .or_else(|| {
            window
                .and_then(|window| window.get("resets_at"))
                .and_then(Value::as_str)
                .map(|value| value.to_string())
        })
}

pub(super) fn find_cached_quota_row<'a>(
    rows: &'a [Value],
    resolved: &str,
    meta: &Metadata,
) -> Option<(&'a Value, CachedQuotaMatchKind)> {
    let email = meta.email.to_ascii_lowercase();
    let record_key = metadata_record_key(meta);
    let identity_key = metadata_identity_key(meta);
    let lane_key = metadata_lane_key(meta);

    if !record_key.is_empty()
        && let Some(row) = rows.iter().find(|row| {
            row.get("record_key")
                .and_then(Value::as_str)
                .is_some_and(|value| value == record_key)
        })
    {
        return Some((row, CachedQuotaMatchKind::RecordKey));
    }

    if !identity_key.is_empty()
        && let Some(row) = rows.iter().find(|row| {
            row.get("identity_key")
                .and_then(Value::as_str)
                .is_some_and(|value| value == identity_key)
                && row
                    .get("lane_key")
                    .and_then(Value::as_str)
                    .is_some_and(|value| normalize_lane_key(value) == lane_key)
        })
    {
        return Some((row, CachedQuotaMatchKind::IdentityLane));
    }

    if let Some(row) = rows.iter().find(|row| {
        row.get("source_account")
            .and_then(Value::as_str)
            .is_some_and(|value| value == resolved)
    }) {
        return Some((row, CachedQuotaMatchKind::SourceAccount));
    }

    if !email.is_empty()
        && lane_key != "unknown"
        && let Some(row) = rows.iter().find(|row| {
            row.get("email")
                .and_then(Value::as_str)
                .map(|value| value.eq_ignore_ascii_case(&email))
                .unwrap_or(false)
                && row
                    .get("lane_key")
                    .and_then(Value::as_str)
                    .is_some_and(|value| normalize_lane_key(value) == lane_key)
        })
    {
        return Some((row, CachedQuotaMatchKind::EmailLane));
    }

    let pinned_lane_root = meta.lane_source.starts_with("cliproxy_");
    if pinned_lane_root {
        return None;
    }

    rows.iter()
        .find(|row| {
            row.get("email")
                .and_then(Value::as_str)
                .map(|value| value.eq_ignore_ascii_case(&email))
                .unwrap_or(false)
        })
        .map(|row| (row, CachedQuotaMatchKind::EmailOnly))
}

pub(super) fn cached_quota_summary_from_row(
    env: &Env,
    resolved: &str,
    meta: &Metadata,
    row: &Value,
    match_kind: CachedQuotaMatchKind,
) -> CachedQuotaSummary {
    let quota = row.get("quota").cloned().unwrap_or(Value::Null);
    let alerts = row
        .get("alerts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let plan_type = quota
        .get("plan_type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let lane_key = normalize_lane_key(&plan_type);
    let quota_verified_at = quota
        .get("fetched_at")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty());
    let preserve_paid_authority =
        lane_key == "free" && metadata_has_newer_paid_authority(meta, quota_verified_at);

    let now = chrono::Utc::now().to_rfc3339();
    let meta_path = env.metadata_file(resolved);
    let _ = update_metadata_map(&meta_path, |object| {
        let has_authoritative_plan =
            !plan_type.trim().is_empty() && lane_key != "unknown" && !preserve_paid_authority;
        if has_authoritative_plan {
            object.insert(
                "last_known_plan_type".to_string(),
                Value::String(plan_type.clone()),
            );
            object.insert(
                "last_known_plan_tier".to_string(),
                Value::String(lane_key.clone()),
            );
            object.insert("lane_key".to_string(), Value::String(lane_key.clone()));
            object.insert(
                "lane_source".to_string(),
                Value::String("quota_cache".to_string()),
            );
            object.insert("last_plan_seen_at".to_string(), Value::String(now.clone()));
        }
        let mut entitlements = object
            .get("entitlements")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut updated = false;
        if has_authoritative_plan {
            for entitlement in &mut entitlements {
                let Some(item) = entitlement.as_object_mut() else {
                    continue;
                };
                let existing_key = item
                    .get("entitlement_key")
                    .and_then(Value::as_str)
                    .map(normalize_lane_key)
                    .unwrap_or_default();
                if existing_key == lane_key {
                    item.insert("lane_key".to_string(), Value::String(lane_key.clone()));
                    item.insert(
                        "lane_source".to_string(),
                        Value::String("quota_cache".to_string()),
                    );
                    item.insert(
                        "lane_last_confirmed_at".to_string(),
                        Value::String(now.clone()),
                    );
                    item.insert(
                        "last_known_plan_type".to_string(),
                        Value::String(plan_type.clone()),
                    );
                    updated = true;
                }
            }
        }
        if !updated && !lane_key.is_empty() && lane_key != "unknown" {
            entitlements.push(json!({
                "entitlement_key": lane_key,
                "lane_key": lane_key,
                "lane_source": "quota_cache",
                "lane_last_confirmed_at": now,
                "last_known_plan_type": plan_type,
            }));
        }
        object.insert("entitlements".to_string(), Value::Array(entitlements));
        if preserve_paid_authority {
            if object
                .get("route_blocked_reason")
                .and_then(Value::as_str)
                .is_some_and(|value| value == "free_plan")
            {
                object.remove("free_plan_since");
                object.remove("route_blocked_reason");
            }
        } else if plan_type == "free" {
            if object
                .get("free_plan_since")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .is_empty()
            {
                object.insert("free_plan_since".to_string(), Value::String(now.clone()));
            }
            object.insert(
                "route_blocked_reason".to_string(),
                Value::String("free_plan".to_string()),
            );
        } else {
            object.remove("free_plan_since");
            object.remove("route_blocked_reason");
        }
    });

    let has_live_quota = quota
        .get("fetched_at")
        .is_some_and(|value| !value.is_null())
        || quota
            .get("primary_window")
            .is_some_and(|value| value.is_object())
        || quota
            .get("secondary_window")
            .is_some_and(|value| value.is_object())
        || quota.get("allowed").is_some_and(|value| !value.is_null())
        || quota
            .get("limit_reached")
            .is_some_and(|value| !value.is_null());

    let evidence_level = if quota.get("error").is_some_and(|value| !value.is_null()) {
        "probe_error"
    } else if !has_live_quota {
        "saved_only"
    } else if quota
        .get("source")
        .and_then(Value::as_str)
        .is_some_and(|value| value == "legacy_wham")
        && match_kind_is_verified(match_kind)
    {
        "fallback_verified"
    } else if match_kind_is_verified(match_kind) {
        "live_verified"
    } else {
        "weak_cached"
    };

    let state = if plan_type == "free" {
        "FREE"
    } else if quota.get("error").is_some_and(|value| !value.is_null()) {
        "ERR"
    } else if !has_live_quota {
        "SAVED"
    } else if alerts
        .iter()
        .any(|item| item.as_str() == Some("weekly-exhausted"))
        || quota
            .get("allowed")
            .and_then(Value::as_bool)
            .is_some_and(|value| !value)
        || quota
            .get("limit_reached")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        "STOP"
    } else if !alerts.is_empty() {
        "WARN"
    } else {
        "OK"
    };

    let primary = quota.get("primary_window");
    let secondary = quota.get("secondary_window");
    let _ = meta; // keeps signature aligned with account metadata based callers
    CachedQuotaSummary {
        state: state.to_string(),
        five_remaining: parse_remaining_percent(primary),
        seven_remaining: parse_remaining_percent(secondary),
        five_reset_at: parse_reset_at(primary),
        seven_reset_at: parse_reset_at(secondary),
        evidence_level: evidence_level.to_string(),
        verified_at: quota
            .get("fetched_at")
            .and_then(Value::as_str)
            .map(|value| value.to_string()),
    }
}

pub(super) fn cached_quota_summary(env: &Env, account: &str) -> Result<Option<CachedQuotaSummary>> {
    let resolved = resolve_account(env, account)?;
    let meta = read_metadata(&env.metadata_file(&resolved));
    if meta.email.is_empty() {
        return Ok(None);
    }
    let Some(cache_path) = quota_cache_file() else {
        return Ok(None);
    };
    let Ok(contents) = fs::read_to_string(cache_path) else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_str::<Value>(&contents) else {
        return Ok(None);
    };
    let Some(rows) = value.get("accounts").and_then(Value::as_array) else {
        return Ok(None);
    };
    let Some((row, match_kind)) = find_cached_quota_row(rows, &resolved, &meta) else {
        if let Some(account) = load_all_cliproxy_usage_snapshots(env)
            .iter()
            .flat_map(|snapshot| snapshot.accounts.iter())
            .filter_map(|account| {
                cliproxy_usage_account_match_rank(account, &resolved, &meta)
                    .map(|rank| (rank, account))
            })
            .max_by(|left, right| left.0.cmp(&right.0))
            .map(|(_, account)| account)
        {
            return Ok(Some(cliproxy_quota_summary(account, "cliproxy_merged")));
        }
        return Ok(None);
    };
    Ok(Some(cached_quota_summary_from_row(
        env, &resolved, &meta, row, match_kind,
    )))
}

#[cfg(test)]
pub(super) fn account_cached_quota_state(env: &Env, account: &str) -> Result<Option<String>> {
    Ok(cached_quota_summary(env, account)?.map(|summary| summary.state))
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
