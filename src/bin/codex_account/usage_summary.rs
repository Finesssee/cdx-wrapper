use super::AccountRecord;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UsageSummary {
    pub(super) total: usize,
    pub(super) usable: usize,
    pub(super) stopped: usize,
    pub(super) blocked: usize,
    pub(super) active: usize,
    pub(super) touched: usize,
    pub(super) live_processes: u64,
}

pub(super) fn usage_summary_from_rows(rows: &[AccountRecord]) -> UsageSummary {
    UsageSummary {
        total: rows.len(),
        usable: rows.iter().filter(|row| row.quota_state == "OK").count(),
        stopped: rows.iter().filter(|row| row.quota_state == "STOP").count(),
        blocked: rows
            .iter()
            .filter(|row| !row.route_blocked_reason.trim().is_empty())
            .count(),
        active: rows.iter().filter(|row| row.active).count(),
        touched: rows.iter().filter(|row| row.touched).count(),
        live_processes: rows.iter().map(|row| row.live_codex_processes).sum(),
    }
}

pub(super) fn render_usage_summary_text(rows: &[AccountRecord]) -> String {
    let summary = usage_summary_from_rows(rows);
    let mut lines = vec![
        "[AI usage]".to_string(),
        format!(
            "CODX · live local/app-server · usable {}/{} · stop {} · blocked {} · active {} · touched {} · live {}",
            summary.usable,
            summary.total,
            summary.stopped,
            summary.blocked,
            summary.active,
            summary.touched,
            summary.live_processes
        ),
    ];

    for row in rows {
        lines.push(format!(
            "{} | {} | {} | {} | {}",
            row.account,
            if row.last_known_plan_type.trim().is_empty() {
                "-"
            } else {
                row.last_known_plan_type.as_str()
            },
            if row.quota_state.trim().is_empty() {
                "-"
            } else {
                row.quota_state.as_str()
            },
            if row.quota_5h.trim().is_empty() {
                "-"
            } else {
                row.quota_5h.as_str()
            },
            if row.quota_7d.trim().is_empty() {
                "-"
            } else {
                row.quota_7d.as_str()
            }
        ));
    }

    lines.join("\n")
}
