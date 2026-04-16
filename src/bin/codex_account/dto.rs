use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct AuthSummaryPayload {
    pub(super) accounts: Vec<AuthSummaryRow>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct AuthSummaryRow {
    pub(super) account: String,
    pub(super) status: Option<String>,
    pub(super) lineage_risk: String,
    pub(super) owner_machine: String,
    pub(super) fresh_here: bool,
    pub(super) hot: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct WorkspaceHint {
    pub(super) key: String,
    pub(super) title: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct QuotaPrewarmState {
    pub(super) started_at: String,
    #[serde(default)]
    pub(super) pid: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct RuntimeCleanupState {
    pub(super) started_at: String,
    #[serde(default)]
    pub(super) pid: Option<u32>,
    #[serde(default)]
    pub(super) trigger_source: String,
}

pub(super) type SmartResumeCandidate = (String, i32, i64, i64, i64, i64, i32, String);

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct McpReportPayload {
    pub(super) summary: McpSummary,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct McpSummary {
    #[serde(default)]
    pub(super) accounts: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct AccountRecord {
    pub(super) account: String,
    pub(super) label: String,
    pub(super) email: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) auth_source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) identity_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) workspace_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) workspace_title: String,
    #[serde(default)]
    pub(super) proven_lane: bool,
    pub(super) note: String,
    pub(super) favorite: bool,
    pub(super) active: bool,
    pub(super) touched: bool,
    pub(super) sessions: usize,
    pub(super) last_session: String,
    pub(super) sessions_are_shared: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) last_known_plan_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) free_plan_since: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) route_blocked_reason: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) quota_state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) quota_5h: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) quota_7d: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) quota_5h_reset: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) quota_7d_reset: String,
    #[serde(default)]
    pub(super) app_server_live_sockets: u64,
    #[serde(default)]
    pub(super) app_server_listeners: u64,
    #[serde(default)]
    pub(super) app_server_managed_instances: u64,
    #[serde(default)]
    pub(super) app_server_stdio_instances: u64,
    #[serde(default)]
    pub(super) app_server_ws_instances: u64,
    #[serde(default)]
    pub(super) app_server_unmanaged_total: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) app_server_summary: String,
    #[serde(default)]
    pub(super) recent_hot_activity: u64,
    #[serde(default)]
    pub(super) recent_warm_activity: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) recent_activity_summary: String,
    #[serde(default)]
    pub(super) active_hot_sessions: u64,
    #[serde(default)]
    pub(super) active_warm_sessions: u64,
    #[serde(default)]
    pub(super) pinned_sessions: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) session_pressure_summary: String,
    #[serde(default)]
    pub(super) live_codex_processes: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) process_pressure_summary: String,
    #[serde(default)]
    pub(super) combined_pressure_score: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) combined_pressure_summary: String,
    #[serde(default)]
    pub(super) routing_learned_score: i64,
    #[serde(default)]
    pub(super) routing_launch_count: u64,
    #[serde(default)]
    pub(super) routing_success_count: u64,
    #[serde(default)]
    pub(super) routing_failure_count: u64,
    pub(super) routing_last_selected_at: String,
    pub(super) routing_last_success_at: String,
    pub(super) routing_last_failure_at: String,
    #[serde(default)]
    pub(super) routing_live_pressure_score: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) routing_score_summary: String,
}

pub(super) fn row_is_route_blocked(row: &AccountRecord) -> bool {
    !row.route_blocked_reason.trim().is_empty()
}

pub(super) fn filter_active_account_records(rows: Vec<AccountRecord>) -> Vec<AccountRecord> {
    rows.into_iter()
        .filter(|row| !row_is_route_blocked(row))
        .collect::<Vec<_>>()
}

pub(super) fn rendered_remaining_percent(value: &str) -> i32 {
    value
        .trim()
        .strip_suffix('%')
        .and_then(|value| value.parse::<i32>().ok())
        .unwrap_or(-1)
}

pub(super) fn account_record_state_rank(state: &str) -> i32 {
    match state {
        "OK" => 4,
        "WARN" => 3,
        "FREE" => 2,
        "STOP" => 1,
        "SAVED" | "ERR" | "" => 0,
        _ => 0,
    }
}

pub(super) fn account_record_quota_rank(row: &AccountRecord) -> (i32, i32, i32, i32) {
    let seven = rendered_remaining_percent(&row.quota_7d);
    let five = rendered_remaining_percent(&row.quota_5h);
    (
        account_record_state_rank(&row.quota_state),
        (seven >= 0) as i32,
        seven,
        five,
    )
}

pub(super) fn account_record_auth_source_rank(row: &AccountRecord) -> i32 {
    match row.auth_source.trim().to_ascii_lowercase().as_str() {
        "fresh_login" | "native_login" => 4,
        "cliproxy_import" | "bootstrap_import" => 0,
        _ => 2,
    }
}

pub(super) fn choose_preferred_account_record(group: Vec<AccountRecord>) -> AccountRecord {
    group
        .into_iter()
        .max_by(|left, right| {
            (
                left.active,
                left.touched,
                left.favorite,
                left.proven_lane,
                account_record_auth_source_rank(left),
                account_record_quota_rank(left),
                left.note != "proxy",
                left.note.contains("cli-proxy-plus"),
                !left.route_blocked_reason.is_empty(),
                !left.last_known_plan_type.is_empty(),
                std::cmp::Reverse(left.account.len()),
                std::cmp::Reverse(left.account.as_str()),
            )
                .cmp(&(
                    right.active,
                    right.touched,
                    right.favorite,
                    right.proven_lane,
                    account_record_auth_source_rank(right),
                    account_record_quota_rank(right),
                    right.note != "proxy",
                    right.note.contains("cli-proxy-plus"),
                    !right.route_blocked_reason.is_empty(),
                    !right.last_known_plan_type.is_empty(),
                    std::cmp::Reverse(right.account.len()),
                    std::cmp::Reverse(right.account.as_str()),
                ))
        })
        .expect("account group should not be empty")
}

pub(super) fn collapse_duplicate_account_records(rows: Vec<AccountRecord>) -> Vec<AccountRecord> {
    let mut grouped = std::collections::BTreeMap::<String, Vec<AccountRecord>>::new();
    let mut visible = Vec::new();

    for row in rows {
        let key = row.account.trim().to_ascii_lowercase();
        if key.is_empty() {
            visible.push(row);
        } else {
            grouped.entry(key).or_default().push(row);
        }
    }

    visible.extend(grouped.into_values().map(choose_preferred_account_record));
    visible
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_summary_payload_default_is_empty() {
        let payload = AuthSummaryPayload::default();
        assert!(payload.accounts.is_empty());
    }

    #[test]
    fn auth_summary_row_tolerates_missing_fields() {
        let json = r#"{"account": "acct-1", "lineage_risk": "", "owner_machine": "", "fresh_here": false, "hot": false}"#;
        let parsed: AuthSummaryRow = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.account, "acct-1");
        assert!(parsed.status.is_none());
        assert!(!parsed.fresh_here);
        assert!(!parsed.hot);
    }

    #[test]
    fn quota_prewarm_state_roundtrip() {
        let state = QuotaPrewarmState {
            started_at: "2026-01-01T00:00:00Z".to_string(),
            pid: Some(1234),
        };
        let json = serde_json::to_string(&state).unwrap();
        let parsed: QuotaPrewarmState = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.pid, Some(1234));
        assert_eq!(parsed.started_at, "2026-01-01T00:00:00Z");
    }

    #[test]
    fn runtime_cleanup_state_default_has_empty_trigger() {
        let parsed: RuntimeCleanupState = serde_json::from_str(r#"{"started_at": ""}"#).unwrap();
        assert!(parsed.pid.is_none());
        assert_eq!(parsed.trigger_source, "");
        assert_eq!(parsed.started_at, "");
    }

    #[test]
    fn mcp_report_payload_accepts_empty_summary() {
        let parsed: McpReportPayload = serde_json::from_str(r#"{"summary": {}}"#).unwrap();
        assert!(parsed.summary.accounts.is_empty());
    }

    #[test]
    fn workspace_hint_equality_is_structural() {
        let a = WorkspaceHint {
            key: "k".to_string(),
            title: "t".to_string(),
        };
        let b = WorkspaceHint {
            key: "k".to_string(),
            title: "t".to_string(),
        };
        assert_eq!(a, b);
    }
}
