use cdx_wrapper::app_server::AppServerInstanceLedger;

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

pub(super) fn apply_combined_pressure_to_account_records(rows: &mut [AccountRecord]) {
    for row in rows {
        row.combined_pressure_score = combined_pressure_score(row);
        row.combined_pressure_summary = render_combined_pressure_summary(row);
    }
}

pub(super) fn combined_pressure_score(row: &AccountRecord) -> u64 {
    row.app_server_live_sockets
        .saturating_mul(1_000)
        .saturating_add(row.app_server_listeners.saturating_mul(200))
        .saturating_add(row.app_server_managed_instances.saturating_mul(25))
}

pub(super) fn render_combined_pressure_summary(row: &AccountRecord) -> String {
    let score = combined_pressure_score(row);
    if score == 0 {
        return String::new();
    }

    let mut parts = Vec::new();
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
