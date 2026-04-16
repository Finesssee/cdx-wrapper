//! Data types shared across cdx-panel's event loop, rendering, and
//! quota helpers. These structs are deliberately `pub(super)`: they
//! are visible to sibling modules in `cdx_panel/` but not exported
//! beyond the binary.

use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct Account {
    pub(super) account: String,
    pub(super) label: String,
    pub(super) email: String,
    pub(super) note: String,
    pub(super) favorite: bool,
    pub(super) active: bool,
    pub(super) touched: bool,
    pub(super) sessions: Option<i64>,
    pub(super) last_session: Option<String>,
    #[serde(default)]
    pub(super) quota_state: String,
    #[serde(default)]
    pub(super) quota_5h: String,
    #[serde(default)]
    pub(super) quota_7d: String,
    #[serde(default)]
    pub(super) quota_detail: String,
    #[serde(default)]
    pub(super) quota_5h_reset: String,
    #[serde(default)]
    pub(super) quota_7d_reset: String,
    #[serde(default)]
    pub(super) quota_alert: bool,
    #[serde(default)]
    pub(super) quota_totals_summary: String,
    #[serde(default)]
    pub(super) app_server_live_sockets: u64,
    #[serde(default)]
    pub(super) app_server_listeners: u64,
    #[serde(default)]
    pub(super) app_server_managed_instances: u64,
    #[serde(default)]
    pub(super) app_server_unmanaged_total: u64,
    #[serde(default)]
    pub(super) app_server_summary: String,
    #[serde(default)]
    pub(super) recent_hot_activity: u64,
    #[serde(default)]
    pub(super) recent_warm_activity: u64,
    #[serde(default)]
    pub(super) recent_activity_summary: String,
    #[serde(default)]
    pub(super) active_hot_sessions: u64,
    #[serde(default)]
    pub(super) active_warm_sessions: u64,
    #[serde(default)]
    pub(super) pinned_sessions: u64,
    #[serde(default)]
    pub(super) session_pressure_summary: String,
    #[serde(default)]
    pub(super) live_codex_processes: u64,
    #[serde(default)]
    pub(super) process_pressure_summary: String,
    #[serde(default)]
    pub(super) combined_pressure_score: u64,
    #[serde(default)]
    pub(super) combined_pressure_summary: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct QuotaSnapshot {
    #[serde(default)]
    pub(super) accounts: Vec<QuotaAccount>,
    #[serde(default)]
    pub(super) quota_totals: Value,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct QuotaAccount {
    #[serde(default)]
    pub(super) email: String,
    #[serde(default)]
    pub(super) quota: Value,
    #[serde(default)]
    pub(super) alerts: Vec<Value>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SortMode {
    Urgency,
    Label,
    FiveHour,
    SevenDay,
}

impl SortMode {
    pub(super) fn next(self) -> Self {
        match self {
            Self::Urgency => Self::Label,
            Self::Label => Self::FiveHour,
            Self::FiveHour => Self::SevenDay,
            Self::SevenDay => Self::Urgency,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Urgency => "urgency",
            Self::Label => "label",
            Self::FiveHour => "5h",
            Self::SevenDay => "7d",
        }
    }
}
