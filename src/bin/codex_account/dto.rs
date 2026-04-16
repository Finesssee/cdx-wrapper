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
