use serde::{Deserialize, Deserializer};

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
