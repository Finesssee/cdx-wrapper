use std::fs;

use anyhow::Result;
use serde::Deserialize;

use super::Env;

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UsageSnapshot {
    #[serde(default)]
    pub snapshot_at: String,
    #[serde(default)]
    pub accounts: Vec<UsageAccount>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UsageAccount {
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub source_account: String,
    #[serde(rename = "total_tokens", default)]
    pub total_tokens: i64,
    #[serde(default)]
    pub alerts: Vec<String>,
    #[serde(default)]
    pub quota: Quota,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Quota {
    #[serde(default)]
    pub allowed: bool,
    #[serde(default)]
    pub limit_reached: bool,
    #[serde(default)]
    pub plan_type: String,
    #[serde(default)]
    pub plan_tier: String,
    #[serde(default)]
    pub primary_window: Option<QuotaWindow>,
    #[serde(default)]
    pub secondary_window: Option<QuotaWindow>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct QuotaWindow {
    #[serde(default)]
    pub remaining_percent: i64,
    #[serde(default)]
    pub used_percent: i64,
}

pub fn load_snapshot(env: &Env) -> Result<UsageSnapshot> {
    if !env.cliproxy_usage_snapshot.exists() {
        return Ok(UsageSnapshot::default());
    }
    let text = fs::read_to_string(&env.cliproxy_usage_snapshot)?;
    Ok(serde_json::from_str(&text)?)
}
