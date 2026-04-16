//! Pure rendering helpers (table layout, badges, percent formatting,
//! quota-state derivation, popup content, centered-rect math) for the
//! cdx panel TUI. Pulled out of `cdx-panel.rs` so the main binary
//! stays focused on the event loop and data fetching.

use chrono::{DateTime, Local};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use serde_json::Value;

use super::types::{Account, QuotaAccount};

#[derive(Clone, Copy)]
pub(super) struct TableLayout {
    pub(super) label_w: u16,
    pub(super) email_w: u16,
    pub(super) flags_w: u16,
    pub(super) last_w: u16,
    pub(super) reset7_w: u16,
}

pub(super) fn table_layout(width: u16) -> TableLayout {
    if width >= 165 {
        TableLayout {
            label_w: 14,
            email_w: 27,
            flags_w: 14,
            last_w: 16,
            reset7_w: 12,
        }
    } else if width >= 145 {
        TableLayout {
            label_w: 12,
            email_w: 24,
            flags_w: 12,
            last_w: 14,
            reset7_w: 11,
        }
    } else if width >= 125 {
        TableLayout {
            label_w: 10,
            email_w: 20,
            flags_w: 10,
            last_w: 12,
            reset7_w: 10,
        }
    } else {
        TableLayout {
            label_w: 8,
            email_w: 16,
            flags_w: 8,
            last_w: 10,
            reset7_w: 9,
        }
    }
}

pub(super) fn badges(account: &Account) -> String {
    let mut items = Vec::new();
    if account.combined_pressure_score >= 10_000 {
        items.push("hot");
    } else if account.combined_pressure_score > 0 {
        items.push("busy");
    }
    if account.favorite {
        items.push("fav");
    }
    if account.active {
        items.push("active");
    }
    if account.touched {
        items.push("touched");
    }
    items.join(",")
}

pub(super) fn render_percent(value: Option<i64>) -> String {
    value
        .map(|value| format!("{value}%"))
        .unwrap_or_else(|| "-".to_string())
}

pub(super) fn quota_row(
    account_quota: Option<QuotaAccount>,
) -> (String, String, String, String, String, String) {
    let Some(account_quota) = account_quota else {
        return (
            "-".to_string(),
            "-".to_string(),
            "-".to_string(),
            String::new(),
            "-".to_string(),
            "-".to_string(),
        );
    };
    let quota = account_quota.quota;
    let alerts = account_quota
        .alerts
        .into_iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    if quota.get("error").is_some() && !quota.get("error").unwrap_or(&Value::Null).is_null() {
        return (
            "ERR".to_string(),
            "-".to_string(),
            "-".to_string(),
            "quota error".to_string(),
            "-".to_string(),
            "-".to_string(),
        );
    }

    let primary = quota.get("primary_window").cloned().unwrap_or(Value::Null);
    let secondary = quota
        .get("secondary_window")
        .cloned()
        .unwrap_or(Value::Null);
    let primary_left = render_percent(primary.get("remaining_percent").and_then(Value::as_i64));
    let secondary_left = render_percent(secondary.get("remaining_percent").and_then(Value::as_i64));
    let reset5 = format_reset(primary.get("reset_at"), false);
    let reset7 = format_reset(secondary.get("reset_at"), true);

    let plan_type = quota
        .get("plan_type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let state = if plan_type == "free" {
        "FREE"
    } else if alerts.iter().any(|item| item == "weekly-exhausted")
        || quota.get("allowed").and_then(Value::as_bool) == Some(false)
        || quota.get("limit_reached").and_then(Value::as_bool) == Some(true)
    {
        "STOP"
    } else if !alerts.is_empty() {
        "WARN"
    } else {
        "OK"
    };
    let detail = if state == "FREE" {
        "free plan".to_string()
    } else if state == "STOP" {
        if alerts.is_empty() {
            "blocked".to_string()
        } else {
            alerts.join(",")
        }
    } else if state == "WARN" {
        alerts.join(",")
    } else {
        plan_type.to_string()
    };
    (
        state.to_string(),
        primary_left,
        secondary_left,
        detail,
        reset5,
        reset7,
    )
}

pub(super) fn format_reset(value: Option<&Value>, weekly: bool) -> String {
    let raw = value
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if raw.is_empty() {
        return "-".to_string();
    }
    let normalized = raw.replace('Z', "+00:00");
    match DateTime::parse_from_rfc3339(&normalized) {
        Ok(parsed) => {
            let local = parsed.with_timezone(&Local);
            if weekly {
                local.format("%b %d %H:%M").to_string()
            } else {
                local.format("%H:%M").to_string()
            }
        }
        Err(_) => raw,
    }
}

pub(super) fn quota_state_rank(state: &str) -> i64 {
    match state {
        "STOP" => 0,
        "FREE" => 1,
        "ERR" => 2,
        "WARN" => 3,
        "OK" => 4,
        "-" => 5,
        _ => 6,
    }
}

pub(super) fn parse_percent(text: &str) -> i64 {
    let value = text.trim().trim_end_matches('%');
    if value.is_empty() || value == "-" {
        -1
    } else {
        value.parse::<i64>().unwrap_or(-1)
    }
}

pub(super) fn quota_style(account: &Account) -> Style {
    let mut style = match account.quota_state.as_str() {
        "OK" => Style::default().fg(Color::Green),
        "WARN" => Style::default().fg(Color::Yellow),
        "STOP" | "ERR" => Style::default().fg(Color::Red),
        "FREE" => Style::default().fg(Color::DarkGray),
        _ => Style::default(),
    };
    if account.combined_pressure_score >= 10_000 {
        style = style.bg(Color::Red).fg(Color::White);
    } else if account.combined_pressure_score > 0 {
        style = style.fg(Color::Cyan);
    }
    if account.quota_alert {
        style = style.add_modifier(Modifier::BOLD);
    }
    style
}

pub(super) fn quota_popup_lines(account: &Account) -> Vec<String> {
    vec![
        format!("label: {}", account.label),
        format!("email: {}", account.email),
        format!("state: {}", account.quota_state),
        format!("5h left: {}", account.quota_5h),
        format!("5h reset: {}", account.quota_5h_reset),
        format!("7d left: {}", account.quota_7d),
        format!("7d reset: {}", account.quota_7d_reset),
        format!(
            "detail: {}",
            if account.quota_detail.is_empty() {
                "-"
            } else {
                &account.quota_detail
            }
        ),
    ]
}

pub(super) fn app_server_popup_lines(account: &Account) -> Vec<String> {
    vec![
        format!("label: {}", account.label),
        format!("email: {}", account.email),
        format!(
            "combined pressure: {}",
            if account.combined_pressure_summary.is_empty() {
                "-"
            } else {
                &account.combined_pressure_summary
            }
        ),
        format!(
            "combined pressure score: {}",
            account.combined_pressure_score
        ),
        format!(
            "live codex processes: {}",
            if account.process_pressure_summary.is_empty() {
                "-"
            } else {
                &account.process_pressure_summary
            }
        ),
        format!("live process count: {}", account.live_codex_processes),
        format!(
            "session pressure: {}",
            if account.session_pressure_summary.is_empty() {
                "-"
            } else {
                &account.session_pressure_summary
            }
        ),
        format!("active hot sessions: {}", account.active_hot_sessions),
        format!("active warm sessions: {}", account.active_warm_sessions),
        format!("pinned sessions: {}", account.pinned_sessions),
        format!(
            "recent activity: {}",
            if account.recent_activity_summary.is_empty() {
                "-"
            } else {
                &account.recent_activity_summary
            }
        ),
        format!("recent hot events: {}", account.recent_hot_activity),
        format!("recent warm events: {}", account.recent_warm_activity),
        format!(
            "summary: {}",
            if account.app_server_summary.is_empty() {
                "-"
            } else {
                &account.app_server_summary
            }
        ),
        format!("live sockets: {}", account.app_server_live_sockets),
        format!("listeners: {}", account.app_server_listeners),
        format!(
            "managed instances: {}",
            account.app_server_managed_instances
        ),
        format!(
            "raw discovered total: {}",
            account.app_server_unmanaged_total
        ),
    ]
}

pub(super) fn centered_rect(width_percent: u16, height: u16, area: Rect) -> Rect {
    let popup_width = area.width.saturating_mul(width_percent).saturating_div(100);
    let popup_height = height.min(area.height.saturating_sub(2).max(3));
    Rect {
        x: area.x + area.width.saturating_sub(popup_width) / 2,
        y: area.y + area.height.saturating_sub(popup_height) / 2,
        width: popup_width.max(20).min(area.width),
        height: popup_height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_percent_accepts_sentinel_and_trimmed_values() {
        assert_eq!(parse_percent("-"), -1);
        assert_eq!(parse_percent(""), -1);
        assert_eq!(parse_percent(" 73% "), 73);
        assert_eq!(parse_percent("not a number"), -1);
    }

    #[test]
    fn quota_state_rank_orders_stop_before_ok() {
        assert!(quota_state_rank("STOP") < quota_state_rank("WARN"));
        assert!(quota_state_rank("WARN") < quota_state_rank("OK"));
        assert!(quota_state_rank("OK") < quota_state_rank("-"));
    }

    #[test]
    fn render_percent_renders_none_as_dash() {
        assert_eq!(render_percent(None), "-");
        assert_eq!(render_percent(Some(42)), "42%");
    }

    #[test]
    fn badges_includes_hot_when_pressure_is_high() {
        let account = Account {
            combined_pressure_score: 20_000,
            favorite: true,
            ..Account::default()
        };
        let out = badges(&account);
        assert!(out.contains("hot"));
        assert!(out.contains("fav"));
    }
}
