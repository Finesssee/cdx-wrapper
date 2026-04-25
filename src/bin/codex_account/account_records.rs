use std::env;

use anyhow::Result;

use cdx_wrapper::v2::{activity, process_usage as v2_process_usage, sessions as v2_sessions};

use super::Commands;
use super::accounts::{display_name, physical_account_metas, resolved_account_metas};
use super::cliproxy_import::{auto_import_cliproxy_new_accounts, materialize_cliproxy_lane_roots};
use super::cliproxy_paths::{cli_proxy_api_auth_dir, cliproxy_auth_dir};
use super::cliproxy_usage::render_remaining_percent;
use super::dto::{
    AccountRecord, collapse_duplicate_account_records, filter_active_account_records,
};
use super::metadata::metadata_identity_key;
use super::picker::{load_routing_memory, render_routing_score_summary};
use super::pressure::{
    apply_app_server_usage_to_account_records, apply_combined_pressure_to_account_records,
    apply_process_usage_to_account_records, apply_recent_activity_to_account_records,
    apply_session_usage_to_account_records,
};
use super::probe::{
    app_server_probe_plan_type, app_server_quota_summary_from_probe, build_app_server_usage_report,
    cached_or_missing_app_server_probe,
};
use super::quota_cache::cached_quota_summary;
use super::state::{active_account, session_summary, touched_account};
use super::{Env, ResolvedAccountMeta};
pub(super) fn cliproxy_auto_import_enabled() -> bool {
    env::var("CODEX_AUTO_IMPORT_CLIPROXY")
        .ok()
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

pub(super) fn should_auto_import_cliproxy(command: Option<&Commands>) -> bool {
    if !cliproxy_auto_import_enabled() {
        return false;
    }
    !matches!(
        command,
        Some(Commands::ShellInit { .. })
            | Some(Commands::Install { .. })
            | Some(Commands::Uninstall { .. })
            | Some(Commands::Login { .. })
            | Some(Commands::RuntimeCleanup { .. })
            | Some(Commands::ImportCliproxy { .. })
            | Some(Commands::AppServerProbe { .. })
            | Some(Commands::AppServerDiscover { .. })
            | Some(Commands::AppServerUsage { .. })
    )
}

pub(super) fn maybe_auto_import_cliproxy(env: &Env, command: Option<&Commands>) -> Result<()> {
    if !should_auto_import_cliproxy(command) {
        return Ok(());
    }
    if cliproxy_auth_dir().is_none() && cli_proxy_api_auth_dir().is_none() {
        return Ok(());
    }
    auto_import_cliproxy_new_accounts(env, Vec::new())?;
    materialize_cliproxy_lane_roots(env)?;
    Ok(())
}

pub(super) fn build_local_account_records(
    env: &Env,
    source_rows: Vec<ResolvedAccountMeta>,
) -> Result<Vec<AccountRecord>> {
    let active = active_account(env).unwrap_or_default();
    let touched = touched_account(env).unwrap_or_default();
    let (sessions, last_session) = session_summary(env)?;
    let app_server_usage = build_app_server_usage_report(env, true, true, false, false, &[])?;
    let app_server_usage_by_account = app_server_usage
        .accounts
        .iter()
        .cloned()
        .map(|row| (row.account.clone(), row))
        .collect::<std::collections::BTreeMap<_, _>>();
    let app_server_unmanaged_total = app_server_usage.summary.unmanaged_discovered_instances;
    let runtime_env = cdx_wrapper::v2::Env::load();
    let process_usage = v2_process_usage::load_process_usage(&runtime_env);
    let recent_activity = activity::load_activity_usage(&runtime_env);
    let session_usage = v2_sessions::load_session_usage(&runtime_env).unwrap_or_default();
    let routing_memory = load_routing_memory(env);
    let mut rows = Vec::new();
    let mut live_quota_accounts = std::collections::BTreeSet::new();
    for row in source_rows {
        let account = row.account;
        let meta = row.metadata;
        let identity_key = metadata_identity_key(&meta);
        let _account_is_hot = account == active
            || account == touched
            || app_server_usage_by_account.contains_key(&account)
            || process_usage
                .get(&account)
                .is_some_and(|usage| usage.live_processes > 0)
            || recent_activity
                .get(&account)
                .is_some_and(|usage| usage.hot_events > 0 || usage.warm_events > 0)
            || session_usage.get(&account).is_some_and(|usage| {
                usage.hot_sessions > 0 || usage.warm_sessions > 0 || usage.pinned_sessions > 0
            });
        let cached_probe = cached_or_missing_app_server_probe(env, &account);
        let probe_plan_type = cached_probe
            .as_ref()
            .and_then(app_server_probe_plan_type)
            .unwrap_or_else(|| meta.last_known_plan_type.clone());
        let live_quota_summary = cached_probe
            .as_ref()
            .and_then(app_server_quota_summary_from_probe);
        let quota_summary = if live_quota_summary.is_some() {
            live_quota_accounts.insert(account.clone());
            live_quota_summary
        } else {
            cached_quota_summary(env, &account)?
        };
        let routing = routing_memory
            .accounts
            .get(&account)
            .cloned()
            .unwrap_or_default();
        let live_pressure_score = -(process_usage
            .get(&account)
            .map(|usage| usage.live_processes)
            .unwrap_or(0) as i64
            * 10_000
            + recent_activity
                .get(&account)
                .map(|usage| usage.hot_events as i64 * 20 + usage.warm_events as i64 * 5)
                .unwrap_or(0)
            + session_usage
                .get(&account)
                .map(|usage| usage.hot_sessions as i64 * 800 + usage.warm_sessions as i64 * 80)
                .unwrap_or(0)
            + app_server_usage_by_account
                .get(&account)
                .map(|usage| {
                    usage.managed_live_socket_count as i64 * 500
                        + usage.managed_listener_count as i64 * 200
                        + usage.managed_instance_count as i64 * 50
                })
                .unwrap_or(0));
        rows.push(AccountRecord {
            account: account.clone(),
            label: display_name(env, &account)?,
            email: meta.email,
            auth_source: meta.auth_source.clone(),
            identity_key,
            workspace_key: meta.workspace_key,
            workspace_title: meta.workspace_title,
            proven_lane: true,
            note: meta.note,
            favorite: meta.favorite,
            active: account == active,
            touched: account == touched,
            sessions,
            last_session: last_session.clone(),
            sessions_are_shared: true,
            last_known_plan_type: probe_plan_type,
            free_plan_since: meta.free_plan_since,
            route_blocked_reason: meta.route_blocked_reason,
            quota_state: quota_summary
                .as_ref()
                .map(|summary| summary.state.clone())
                .unwrap_or_else(|| "SAVED".to_string()),
            quota_5h: quota_summary
                .as_ref()
                .map(|summary| render_remaining_percent(summary.five_remaining))
                .unwrap_or_default(),
            quota_7d: quota_summary
                .as_ref()
                .map(|summary| render_remaining_percent(summary.seven_remaining))
                .unwrap_or_default(),
            quota_5h_reset: quota_summary
                .as_ref()
                .and_then(|summary| summary.five_reset_at.clone())
                .unwrap_or_default(),
            quota_7d_reset: quota_summary
                .as_ref()
                .and_then(|summary| summary.seven_reset_at.clone())
                .unwrap_or_default(),
            app_server_live_sockets: 0,
            app_server_listeners: 0,
            app_server_managed_instances: 0,
            app_server_stdio_instances: 0,
            app_server_ws_instances: 0,
            app_server_unmanaged_total: 0,
            app_server_summary: String::new(),
            recent_hot_activity: 0,
            recent_warm_activity: 0,
            recent_activity_summary: String::new(),
            active_hot_sessions: 0,
            active_warm_sessions: 0,
            pinned_sessions: 0,
            session_pressure_summary: String::new(),
            live_codex_processes: 0,
            process_pressure_summary: String::new(),
            combined_pressure_score: 0,
            combined_pressure_summary: String::new(),
            routing_learned_score: routing.trust_score_milli,
            routing_launch_count: routing.launch_count,
            routing_success_count: routing.success_count,
            routing_failure_count: routing.failure_count,
            routing_last_selected_at: routing.last_selected_at,
            routing_last_success_at: routing.last_success_at,
            routing_last_failure_at: routing.last_failure_at,
            routing_live_pressure_score: live_pressure_score,
            routing_score_summary: render_routing_score_summary(
                routing.trust_score_milli,
                live_pressure_score,
                routing.launch_count,
                routing.success_count,
                routing.failure_count,
            ),
        });
    }
    apply_app_server_usage_to_account_records(
        &mut rows,
        &app_server_usage_by_account,
        app_server_unmanaged_total,
    );
    apply_process_usage_to_account_records(&mut rows, &process_usage);
    apply_recent_activity_to_account_records(&mut rows, &recent_activity);
    apply_session_usage_to_account_records(&mut rows, &session_usage);
    apply_combined_pressure_to_account_records(&mut rows);
    rows = collapse_duplicate_account_records(rows);

    rows.sort_by(|left, right| {
        (
            !left.active,
            std::cmp::Reverse(left.combined_pressure_score),
            !left.touched,
            !left.favorite,
            left.label.to_ascii_lowercase(),
            left.account.to_ascii_lowercase(),
        )
            .cmp(&(
                !right.active,
                std::cmp::Reverse(right.combined_pressure_score),
                !right.touched,
                !right.favorite,
                right.label.to_ascii_lowercase(),
                right.account.to_ascii_lowercase(),
            ))
    });
    Ok(rows)
}

pub(super) fn account_records_all(env: &Env) -> Result<Vec<AccountRecord>> {
    build_local_account_records(env, physical_account_metas(env)?)
}

pub(super) fn account_records(env: &Env) -> Result<Vec<AccountRecord>> {
    Ok(filter_active_account_records(build_local_account_records(
        env,
        resolved_account_metas(env)?,
    )?))
}

pub(super) fn print_account_list(env: &Env, all: bool) -> Result<()> {
    let rows = if all {
        account_records_all(env)?
    } else {
        account_records(env)?
    };
    for row in rows {
        let mut badges = Vec::new();
        if row.favorite {
            badges.push("fav");
        }
        if row.active {
            badges.push("active");
        }
        if row.touched {
            badges.push("touched");
        }
        let mut note = row.note.clone();
        if !row.quota_state.trim().is_empty()
            || !row.quota_5h.trim().is_empty()
            || !row.quota_7d.trim().is_empty()
        {
            let quota_summary = format!(
                "quota {} {} {}",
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
                },
            );
            note = if note.is_empty() {
                quota_summary
            } else {
                format!("{} | {}", quota_summary, note)
            };
        }
        if !row.combined_pressure_summary.trim().is_empty() {
            note = if note.is_empty() {
                row.combined_pressure_summary.clone()
            } else {
                format!("{} | {}", row.combined_pressure_summary, note)
            };
        }
        if !row.process_pressure_summary.trim().is_empty() {
            note = if note.is_empty() {
                row.process_pressure_summary.clone()
            } else {
                format!("{} | {}", row.process_pressure_summary, note)
            };
        }
        if !row.session_pressure_summary.trim().is_empty() {
            note = if note.is_empty() {
                row.session_pressure_summary.clone()
            } else {
                format!("{} | {}", row.session_pressure_summary, note)
            };
        }
        if !row.recent_activity_summary.trim().is_empty() {
            note = if note.is_empty() {
                row.recent_activity_summary.clone()
            } else {
                format!("{} | {}", row.recent_activity_summary, note)
            };
        }
        if !row.app_server_summary.trim().is_empty() {
            note = if note.is_empty() {
                row.app_server_summary.clone()
            } else {
                format!("{} | {}", row.app_server_summary, note)
            };
        }
        if !badges.is_empty() {
            let suffix = format!("[{}]", badges.join(" "));
            note = if note.is_empty() {
                suffix
            } else {
                format!("{note} {suffix}")
            };
        }
        println!(
            "{}\t{}\t{}\t{}\t{}",
            row.label, row.email, note, row.sessions, row.last_session
        );
    }
    Ok(())
}
