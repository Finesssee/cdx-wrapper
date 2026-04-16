use std::env;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Deserializer};

use super::metadata::Metadata;
use super::picker::{compact_picker_label, shorten_picker_text};
use super::{
    CachedQuotaSummary, Env, metadata_lane_key, normalize_lane_key, quota_cache_candidate_score,
};

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct CliproxyUsageSnapshot {
    #[serde(default)]
    pub(super) _snapshot_at: String,
    #[serde(default)]
    pub(super) accounts: Vec<CliproxyUsageAccount>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct CliproxyUsageAccount {
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    pub(super) identity: String,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    pub(super) _account_id: String,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    pub(super) email: String,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    pub(super) label: String,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    pub(super) source_account: String,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    pub(super) _expired: String,
    #[serde(default, deserialize_with = "deserialize_cliproxy_quota_or_default")]
    pub(super) quota: CliproxyUsageQuota,
    #[serde(
        default,
        rename = "planType",
        deserialize_with = "deserialize_string_or_default"
    )]
    pub(super) plan_type: String,
    #[serde(
        default,
        rename = "planTier",
        deserialize_with = "deserialize_string_or_default"
    )]
    pub(super) plan_tier: String,
    #[serde(default)]
    pub(super) alerts: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct CliproxyUsageQuota {
    #[serde(default)]
    pub(super) allowed: Option<bool>,
    #[serde(default)]
    pub(super) limit_reached: Option<bool>,
    #[serde(default)]
    pub(super) plan_type: Option<String>,
    #[serde(default)]
    pub(super) plan_tier: Option<String>,
    #[serde(default)]
    pub(super) primary_window: Option<CliproxyUsageWindow>,
    #[serde(default)]
    pub(super) secondary_window: Option<CliproxyUsageWindow>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct CliproxyUsageWindow {
    #[serde(default)]
    pub(super) remaining_percent: Option<i64>,
    #[serde(default)]
    pub(super) _reset_at: String,
}

pub(super) fn deserialize_cliproxy_quota_or_default<'de, D>(
    deserializer: D,
) -> std::result::Result<CliproxyUsageQuota, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<CliproxyUsageQuota>::deserialize(deserializer)?.unwrap_or_default())
}

pub(super) fn deserialize_string_or_default<'de, D>(
    deserializer: D,
) -> std::result::Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

pub(super) fn cliproxy_usage_snapshot_candidates(env: &Env) -> Vec<PathBuf> {
    if let Ok(value) = env::var("CLIPROXY_CODEX_USAGE_SNAPSHOT") {
        return vec![PathBuf::from(value)];
    }
    let mut candidates = Vec::new();
    for candidate in [
        env::var("CLIPROXY_STATE_HOME").ok().map(PathBuf::from),
        env::var("CLIPROXY_REPO_HOME").ok().map(PathBuf::from),
        env::var("CLIPROXY_HOME").ok().map(PathBuf::from),
        Some(env.base_home.join("cli-proxy-plus")),
        Some(env.base_home.join("Developer").join("cli-proxy-plus")),
    ]
    .into_iter()
    .flatten()
    {
        candidates.push(candidate.join("logs").join("codex-usage.latest.json"));
    }
    candidates.sort();
    candidates.dedup();
    candidates
}

pub(super) fn cliproxy_usage_snapshot_path(env: &Env) -> PathBuf {
    if let Some(path) = cliproxy_usage_snapshot_candidates(env)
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
    {
        return path;
    }
    env.base_home
        .join("cli-proxy-plus")
        .join("logs")
        .join("codex-usage.latest.json")
}

pub(super) fn cliproxy_usage_account_has_live_quota(account: &CliproxyUsageAccount) -> bool {
    account.quota.allowed.is_some()
        || account.quota.limit_reached.is_some()
        || account.quota.primary_window.is_some()
        || account.quota.secondary_window.is_some()
}

pub(super) fn cliproxy_usage_account_overlay_rank(
    target: &CliproxyUsageAccount,
    donor: &CliproxyUsageAccount,
) -> Option<(i32, bool)> {
    if !cliproxy_usage_account_has_live_quota(donor) {
        return None;
    }
    let same_email =
        !target.email.trim().is_empty() && target.email.eq_ignore_ascii_case(donor.email.trim());
    if target.source_account == donor.source_account && !target.source_account.trim().is_empty() {
        return Some((4, same_email));
    }
    if !same_email {
        return None;
    }
    let target_plan = cliproxy_plan_type(target);
    let donor_plan = cliproxy_plan_type(donor);
    if !target_plan.trim().is_empty() && target_plan == donor_plan {
        return Some((3, true));
    }
    let target_lane = cliproxy_lane_key(target);
    let donor_lane = cliproxy_lane_key(donor);
    if !target_lane.trim().is_empty() && target_lane == donor_lane {
        return Some((2, true));
    }
    Some((1, true))
}

pub(super) fn load_cliproxy_usage_snapshot(env: &Env) -> Option<CliproxyUsageSnapshot> {
    let primary_path = cliproxy_usage_snapshot_path(env);
    let text = fs::read_to_string(&primary_path).ok()?;
    let mut snapshot = serde_json::from_str::<CliproxyUsageSnapshot>(&text).ok()?;
    let overlay_snapshots = cliproxy_usage_snapshot_candidates(env)
        .into_iter()
        .filter(|path| path.exists() && path != &primary_path)
        .filter_map(|path| {
            fs::read_to_string(path)
                .ok()
                .and_then(|text| serde_json::from_str::<CliproxyUsageSnapshot>(&text).ok())
        })
        .collect::<Vec<_>>();
    if overlay_snapshots.is_empty() {
        return Some(snapshot);
    }
    for account in &mut snapshot.accounts {
        if cliproxy_usage_account_has_live_quota(account) {
            continue;
        }
        let donor = overlay_snapshots
            .iter()
            .flat_map(|snapshot| snapshot.accounts.iter())
            .filter_map(|candidate| {
                cliproxy_usage_account_overlay_rank(account, candidate)
                    .map(|rank| (rank, candidate))
            })
            .max_by(|left, right| left.0.cmp(&right.0))
            .map(|(_, candidate)| candidate.clone());
        if let Some(donor) = donor {
            account.quota = donor.quota;
            if account.alerts.is_empty() {
                account.alerts = donor.alerts;
            }
            if account.plan_type.trim().is_empty() {
                account.plan_type = donor.plan_type;
            }
            if account.plan_tier.trim().is_empty() {
                account.plan_tier = donor.plan_tier;
            }
        }
    }
    Some(snapshot)
}

pub(super) fn load_all_cliproxy_usage_snapshots(env: &Env) -> Vec<CliproxyUsageSnapshot> {
    cliproxy_usage_snapshot_candidates(env)
        .into_iter()
        .filter(|path| path.exists())
        .filter_map(|path| {
            fs::read_to_string(path)
                .ok()
                .and_then(|text| serde_json::from_str::<CliproxyUsageSnapshot>(&text).ok())
        })
        .collect()
}

pub(super) fn cliproxy_plan_type(account: &CliproxyUsageAccount) -> String {
    if !account.plan_type.trim().is_empty() {
        account.plan_type.trim().to_string()
    } else {
        account.quota.plan_type.clone().unwrap_or_default()
    }
}

pub(super) fn cliproxy_lane_key(account: &CliproxyUsageAccount) -> String {
    let lane = if !account.plan_tier.trim().is_empty() {
        account.plan_tier.trim().to_string()
    } else if let Some(plan_tier) = &account.quota.plan_tier {
        plan_tier.trim().to_string()
    } else {
        cliproxy_plan_type(account)
    };
    normalize_lane_key(&lane)
}

pub(super) fn cliproxy_window_remaining(window: &Option<CliproxyUsageWindow>) -> i64 {
    window
        .as_ref()
        .and_then(|value| value.remaining_percent)
        .unwrap_or(-1)
}

pub(super) fn render_remaining_percent(value: i64) -> String {
    if value < 0 {
        String::new()
    } else {
        format!("{value}%")
    }
}

pub(super) fn cliproxy_state(account: &CliproxyUsageAccount) -> String {
    let plan_type = cliproxy_plan_type(account);
    if plan_type == "free" {
        "FREE".to_string()
    } else if account.quota.allowed == Some(false)
        || account.quota.limit_reached == Some(true)
        || account.alerts.iter().any(|alert| {
            matches!(
                alert.as_str(),
                "blocked" | "limit-reached" | "weekly-exhausted"
            )
        })
    {
        "STOP".to_string()
    } else if !account.alerts.is_empty() {
        "WARN".to_string()
    } else {
        "OK".to_string()
    }
}

pub(super) fn cliproxy_quota_summary(
    account: &CliproxyUsageAccount,
    evidence_level: &str,
) -> CachedQuotaSummary {
    CachedQuotaSummary {
        state: cliproxy_state(account),
        five_remaining: cliproxy_window_remaining(&account.quota.primary_window),
        seven_remaining: cliproxy_window_remaining(&account.quota.secondary_window),
        five_reset_at: account.quota.primary_window.as_ref().and_then(|value| {
            (!value._reset_at.trim().is_empty()).then(|| value._reset_at.clone())
        }),
        seven_reset_at: account.quota.secondary_window.as_ref().and_then(|value| {
            (!value._reset_at.trim().is_empty()).then(|| value._reset_at.clone())
        }),
        evidence_level: evidence_level.to_string(),
        verified_at: None,
    }
}

pub(super) fn cliproxy_usage_account_match_rank(
    account: &CliproxyUsageAccount,
    resolved: &str,
    meta: &Metadata,
) -> Option<i32> {
    let email = meta.email.trim();
    let lane_key = metadata_lane_key(meta);
    let plan_type = meta.last_known_plan_type.trim();

    if !resolved.is_empty() && account.source_account == resolved {
        return Some(4);
    }

    if !email.is_empty() && !plan_type.is_empty() {
        let plan_type = plan_type.to_ascii_lowercase();
        if account.email.eq_ignore_ascii_case(email)
            && cliproxy_plan_type(account).to_ascii_lowercase() == plan_type
        {
            return Some(3);
        }
    }

    if !email.is_empty()
        && !lane_key.is_empty()
        && lane_key != "unknown"
        && account.email.eq_ignore_ascii_case(email)
        && cliproxy_lane_key(account) == lane_key
    {
        return Some(2);
    }

    if !email.is_empty() && account.email.eq_ignore_ascii_case(email) {
        return Some(1);
    }

    None
}

pub(super) fn cliproxy_picker_acct(account: &CliproxyUsageAccount) -> String {
    let base = if account.label.trim().is_empty() {
        if account.email.trim().is_empty() {
            account.source_account.trim().to_string()
        } else {
            account.email.trim().to_string()
        }
    } else {
        account.label.trim().to_string()
    };
    let lane_key = cliproxy_lane_key(account);
    if lane_key.is_empty() || lane_key == "unknown" {
        compact_picker_label(&account.source_account, &base, &account.email)
    } else {
        shorten_picker_text(&format!("{base} [{lane_key}]"), 20)
    }
}

pub(super) fn find_cliproxy_usage_account(env: &Env, query: &str) -> Option<CliproxyUsageAccount> {
    let needle = query.trim();
    if needle.is_empty() {
        return None;
    }
    let lowered = needle.to_ascii_lowercase();
    load_cliproxy_usage_snapshot(env)?
        .accounts
        .into_iter()
        .find(|account| {
            account.source_account == needle
                || (!account.email.trim().is_empty()
                    && account.email.to_ascii_lowercase() == lowered)
                || (!account.label.trim().is_empty()
                    && account.label.to_ascii_lowercase() == lowered)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_minimal_snapshot() {
        let json = r#"{"accounts": []}"#;
        let snap: CliproxyUsageSnapshot = serde_json::from_str(json).unwrap();
        assert!(snap.accounts.is_empty());
        assert!(snap._snapshot_at.is_empty());
    }

    #[test]
    fn deserialize_string_or_default_tolerates_null() {
        let json = r#"{"accounts": [{"email": null, "label": null, "planType": null}]}"#;
        let snap: CliproxyUsageSnapshot = serde_json::from_str(json).unwrap();
        assert_eq!(snap.accounts.len(), 1);
        let account = &snap.accounts[0];
        assert_eq!(account.email, "");
        assert_eq!(account.label, "");
        assert_eq!(account.plan_type, "");
    }

    #[test]
    fn deserialize_cliproxy_quota_tolerates_null() {
        let json = r#"{"accounts": [{"quota": null}]}"#;
        let snap: CliproxyUsageSnapshot = serde_json::from_str(json).unwrap();
        let account = &snap.accounts[0];
        assert!(account.quota.allowed.is_none());
        assert!(account.quota.primary_window.is_none());
    }

    #[test]
    fn deserializes_full_account() {
        let json = r#"{
            "accounts": [{
                "identity": "id-1",
                "email": "a@b.co",
                "label": "alpha",
                "planType": "pro",
                "planTier": "tier-1",
                "alerts": ["weekly-warning"],
                "quota": {
                    "allowed": true,
                    "limit_reached": false,
                    "primary_window": {"remaining_percent": 42, "_reset_at": "2026-01-01T00:00:00Z"},
                    "secondary_window": {"remaining_percent": 7}
                }
            }]
        }"#;
        let snap: CliproxyUsageSnapshot = serde_json::from_str(json).unwrap();
        let account = &snap.accounts[0];
        assert_eq!(account.identity, "id-1");
        assert_eq!(account.plan_type, "pro");
        assert_eq!(account.alerts, vec!["weekly-warning".to_string()]);
        assert_eq!(account.quota.allowed, Some(true));
        assert_eq!(
            account
                .quota
                .primary_window
                .as_ref()
                .unwrap()
                .remaining_percent,
            Some(42)
        );
        assert_eq!(
            account.quota.primary_window.as_ref().unwrap()._reset_at,
            "2026-01-01T00:00:00Z"
        );
    }
}
