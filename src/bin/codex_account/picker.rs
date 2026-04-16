use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug)]
pub(super) struct PickerRow {
    pub(super) account: String,
    pub(super) acct: String,
    pub(super) email: String,
    pub(super) tag: String,
    pub(super) state: String,
    pub(super) five: String,
    pub(super) seven: String,
    pub(super) detail: String,
    pub(super) favorite: bool,
    pub(super) five_remaining: i64,
    pub(super) seven_remaining: i64,
    pub(super) state_rank: i32,
    pub(super) evidence_rank: i32,
    pub(super) learned_score: i64,
    pub(super) live_pressure_score: i64,
    pub(super) lane_key: String,
    pub(super) identity_key: String,
    pub(super) multi_lane_identity: bool,
    pub(super) proxy_only: bool,
    pub(super) smart_resume_eligible: bool,
}

#[derive(Clone, Debug)]
pub(super) struct PickerState {
    pub(super) sessions_hint: String,
    pub(super) quota_fresh: bool,
    pub(super) free_hidden: usize,
    pub(super) rows: Vec<PickerRow>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct RoutingMemory {
    #[serde(default)]
    pub(super) accounts: BTreeMap<String, RoutingAccountMemory>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct RoutingAccountMemory {
    #[serde(default)]
    pub(super) launch_count: u64,
    #[serde(default)]
    pub(super) success_count: u64,
    #[serde(default)]
    pub(super) failure_count: u64,
    #[serde(default)]
    pub(super) trust_score_milli: i64,
    #[serde(default)]
    pub(super) last_selected_at: String,
    #[serde(default)]
    pub(super) last_success_at: String,
    #[serde(default)]
    pub(super) last_failure_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_memory_defaults_empty() {
        let mem = RoutingMemory::default();
        assert!(mem.accounts.is_empty());
    }

    #[test]
    fn routing_memory_roundtrips_json() {
        let mut mem = RoutingMemory::default();
        mem.accounts.insert(
            "acct-1".to_string(),
            RoutingAccountMemory {
                launch_count: 3,
                success_count: 2,
                failure_count: 1,
                trust_score_milli: 1500,
                last_selected_at: "2026-01-02T03:04:05Z".to_string(),
                ..Default::default()
            },
        );
        let json = serde_json::to_string(&mem).unwrap();
        let parsed: RoutingMemory = serde_json::from_str(&json).unwrap();
        let row = parsed.accounts.get("acct-1").unwrap();
        assert_eq!(row.launch_count, 3);
        assert_eq!(row.success_count, 2);
        assert_eq!(row.failure_count, 1);
        assert_eq!(row.trust_score_milli, 1500);
        assert_eq!(row.last_success_at, "");
    }

    #[test]
    fn routing_account_memory_tolerates_missing_fields() {
        let parsed: RoutingAccountMemory = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed.launch_count, 0);
        assert_eq!(parsed.trust_score_milli, 0);
        assert_eq!(parsed.last_failure_at, "");
    }
}
