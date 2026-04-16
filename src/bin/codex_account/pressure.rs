use cdx_wrapper::app_server::AppServerInstanceLedger;
use cdx_wrapper::v2::{activity, process_usage as v2_process_usage, sessions as v2_sessions};

use super::AppServerUsageAccountRow;
use super::dto::AccountRecord;

pub(super) fn render_app_server_summary(
    live_sockets: u64,
    listeners: u64,
    managed_instances: u64,
) -> String {
    let mut parts = Vec::new();
    if live_sockets > 0 {
        parts.push(format!("ws:{live_sockets}"));
    }
    if listeners > 0 {
        parts.push(format!("listen:{listeners}"));
    }
    if managed_instances > 0 {
        parts.push(format!("app:{managed_instances}"));
    }
    parts.join(" ")
}

pub(super) fn apply_app_server_usage_to_account_records(
    rows: &mut [AccountRecord],
    usage_by_account: &std::collections::BTreeMap<String, AppServerUsageAccountRow>,
    unmanaged_total: u64,
) {
    for row in rows {
        row.app_server_unmanaged_total = unmanaged_total;
        if let Some(usage) = usage_by_account.get(&row.account) {
            row.app_server_live_sockets = usage.managed_live_socket_count;
            row.app_server_listeners = usage.managed_listener_count;
            row.app_server_managed_instances = usage.managed_instance_count;
            row.app_server_stdio_instances = usage.managed_stdio_count;
            row.app_server_ws_instances = usage.managed_ws_count;
            row.app_server_summary = usage.app_server_summary.clone();
        }
    }
}

pub(super) fn apply_process_usage_to_account_records(
    rows: &mut [AccountRecord],
    usage_by_account: &std::collections::BTreeMap<String, v2_process_usage::ProcessUsage>,
) {
    for row in rows {
        if let Some(usage) = usage_by_account.get(&row.account) {
            row.live_codex_processes = usage.live_processes;
            row.process_pressure_summary = render_process_pressure_summary(usage.live_processes);
        }
    }
}

pub(super) fn apply_combined_pressure_to_account_records(rows: &mut [AccountRecord]) {
    for row in rows {
        row.combined_pressure_score = combined_pressure_score(row);
        row.combined_pressure_summary = render_combined_pressure_summary(row);
    }
}

pub(super) fn apply_recent_activity_to_account_records(
    rows: &mut [AccountRecord],
    activity_by_account: &std::collections::BTreeMap<String, activity::ActivityUsage>,
) {
    for row in rows {
        if let Some(activity) = activity_by_account.get(&row.account) {
            row.recent_hot_activity = activity.hot_events;
            row.recent_warm_activity = activity.warm_events;
            row.recent_activity_summary =
                render_recent_activity_summary(activity.hot_events, activity.warm_events);
        }
    }
}

pub(super) fn apply_session_usage_to_account_records(
    rows: &mut [AccountRecord],
    usage_by_account: &std::collections::BTreeMap<String, v2_sessions::SessionUsage>,
) {
    for row in rows {
        if let Some(usage) = usage_by_account.get(&row.account) {
            row.active_hot_sessions = usage.hot_sessions;
            row.active_warm_sessions = usage.warm_sessions;
            row.pinned_sessions = usage.pinned_sessions;
            row.session_pressure_summary = render_session_pressure_summary(
                usage.hot_sessions,
                usage.warm_sessions,
                usage.pinned_sessions,
            );
        }
    }
}

pub(super) fn render_recent_activity_summary(hot_events: u64, warm_events: u64) -> String {
    let mut parts = Vec::new();
    if hot_events > 0 {
        parts.push(format!("hot:{hot_events}"));
    }
    if warm_events > 0 {
        parts.push(format!("warm:{warm_events}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("recent {}", parts.join(" "))
    }
}

pub(super) fn render_process_pressure_summary(live_processes: u64) -> String {
    if live_processes == 0 {
        String::new()
    } else {
        format!("codex-live:{live_processes}")
    }
}

pub(super) fn combined_pressure_score(row: &AccountRecord) -> u64 {
    row.live_codex_processes
        .saturating_mul(10_000)
        .saturating_add(row.app_server_live_sockets.saturating_mul(1_000))
        .saturating_add(row.active_hot_sessions.saturating_mul(800))
        .saturating_add(row.app_server_listeners.saturating_mul(200))
        .saturating_add(row.active_warm_sessions.saturating_mul(120))
        .saturating_add(row.pinned_sessions.saturating_mul(40))
        .saturating_add(row.app_server_managed_instances.saturating_mul(25))
        .saturating_add(row.recent_hot_activity.saturating_mul(20))
        .saturating_add(row.recent_warm_activity.saturating_mul(10))
}

pub(super) fn render_combined_pressure_summary(row: &AccountRecord) -> String {
    let score = combined_pressure_score(row);
    if score == 0 {
        return String::new();
    }

    let mut parts = Vec::new();
    if row.live_codex_processes > 0 {
        parts.push(format!("cdx:{}", row.live_codex_processes));
    }
    if row.active_hot_sessions > 0 || row.active_warm_sessions > 0 || row.pinned_sessions > 0 {
        parts.push(format!(
            "sess:{}/{}/{}",
            row.active_hot_sessions, row.active_warm_sessions, row.pinned_sessions
        ));
    }
    if row.recent_hot_activity > 0 || row.recent_warm_activity > 0 {
        parts.push(format!(
            "recent:{}/{}",
            row.recent_hot_activity, row.recent_warm_activity
        ));
    }
    if row.app_server_live_sockets > 0
        || row.app_server_listeners > 0
        || row.app_server_managed_instances > 0
    {
        parts.push(format!(
            "app:{}/{}/{}",
            row.app_server_live_sockets, row.app_server_listeners, row.app_server_managed_instances
        ));
    }

    format!("pressure {} {}", score, parts.join(" "))
}

pub(super) fn render_session_pressure_summary(
    hot_sessions: u64,
    warm_sessions: u64,
    pinned_sessions: u64,
) -> String {
    let mut parts = Vec::new();
    if hot_sessions > 0 {
        parts.push(format!("live:{hot_sessions}"));
    }
    if warm_sessions > 0 {
        parts.push(format!("warm:{warm_sessions}"));
    }
    if pinned_sessions > 0 {
        parts.push(format!("pins:{pinned_sessions}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("sessions {}", parts.join(" "))
    }
}

pub(super) fn app_server_instance_is_connection(instance: &AppServerInstanceLedger) -> bool {
    instance.managed
        && instance.transport == "ws"
        && instance.coverage == "telemetry"
        && instance.instance_id.contains("-conn-")
}

pub(super) fn app_server_instance_is_live(
    instance: &AppServerInstanceLedger,
    running_pids: &std::collections::BTreeSet<u32>,
) -> bool {
    if instance.exited_at.is_some() {
        return false;
    }
    match instance.pid {
        Some(pid) if !running_pids.is_empty() => running_pids.contains(&pid),
        _ => true,
    }
}
