use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitCode, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use cdx_wrapper::app_server::{
    AppServerProbeRecord, AppServerRateLimitSnapshot, AppServerRateWindow, load_probe, now_rfc3339,
    probe_path, write_probe,
};
use chrono::Utc;
use serde::Serialize;
use serde_json::{Value, json};

use super::Env;
use super::accounts::{
    rendered_display_name, resolve_account, resolved_account_metas, visible_account_names,
};
use super::app_server_rpc::{
    current_app_server_processes, discover_app_server_instances,
    discover_app_server_instances_with_processes, parse_account_snapshot, parse_rate_limits_map,
    parse_rate_limits_snapshot, parse_thread_list,
};
use super::env_command::codex_env_command;
use super::metadata::{
    Metadata, lane_is_paid, metadata_identity_key, metadata_lane_key, metadata_record_key,
    normalize_lane_key, normalized_metadata_entitlements, read_metadata,
    upsert_metadata_entitlement, write_metadata,
};
use super::pressure::{
    app_server_instance_is_connection, app_server_instance_is_live, render_app_server_summary,
};
use super::quota_evidence::CachedQuotaSummary;
use super::state::{active_account, touched_account};

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct AppServerUsageAccountRow {
    pub(crate) account: String,
    pub(crate) label: String,
    pub(crate) email: String,
    pub(crate) active: bool,
    pub(crate) touched: bool,
    pub(crate) managed_live_socket_count: u64,
    pub(crate) managed_listener_count: u64,
    pub(crate) managed_instance_count: u64,
    pub(crate) managed_stdio_count: u64,
    pub(crate) managed_ws_count: u64,
    pub(crate) managed_turn_count: u64,
    pub(crate) managed_total_tokens: u64,
    pub(crate) app_server_summary: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub(super) struct AppServerUsageDiscoveredRow {
    pub(super) pid: u32,
    pub(super) transport: String,
    pub(super) coverage: String,
    pub(super) listen_url: String,
    pub(super) label: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub(super) struct AppServerUsageSummary {
    pub(super) account_count: usize,
    pub(super) active_account_count: usize,
    pub(super) total_live_sockets: u64,
    pub(super) total_listeners: u64,
    pub(super) total_managed_instances: u64,
    pub(super) unmanaged_discovered_instances: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub(super) struct AppServerUsageReport {
    pub(super) generated_at: String,
    pub(super) accounts: Vec<AppServerUsageAccountRow>,
    pub(super) unassigned_discovered: Vec<AppServerUsageDiscoveredRow>,
    pub(super) summary: AppServerUsageSummary,
}

pub(super) fn run_app_server_usage_command(
    env: &Env,
    all: bool,
    json_output: bool,
    include_discovered: bool,
    managed_only: bool,
    active_only: bool,
    accounts: Vec<String>,
) -> Result<ExitCode> {
    let report = build_app_server_usage_report(
        env,
        all,
        include_discovered,
        managed_only,
        active_only,
        &accounts,
    )?;
    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(ExitCode::SUCCESS);
    }

    println!("account\tlabel\tlive_ws\tlisten\tmanaged\tstdio\tws\tturns\ttokens");
    for row in &report.accounts {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            row.account,
            row.label,
            row.managed_live_socket_count,
            row.managed_listener_count,
            row.managed_instance_count,
            row.managed_stdio_count,
            row.managed_ws_count,
            row.managed_turn_count,
            row.managed_total_tokens,
        );
    }

    if include_discovered && !managed_only && !report.unassigned_discovered.is_empty() {
        println!();
        println!("pid\ttransport\tcoverage\tlisten\tlabel");
        for row in &report.unassigned_discovered {
            println!(
                "{}\t{}\t{}\t{}\t{}",
                row.pid, row.transport, row.coverage, row.listen_url, row.label
            );
        }
    }

    Ok(ExitCode::SUCCESS)
}

pub(super) fn build_app_server_usage_report(
    env: &Env,
    all: bool,
    include_discovered: bool,
    managed_only: bool,
    active_only: bool,
    accounts: &[String],
) -> Result<AppServerUsageReport> {
    let targets = app_server_probe_targets(env, all, accounts)?;
    let active = active_account(env).unwrap_or_default();
    let touched = touched_account(env).unwrap_or_default();
    let resolved = resolved_account_metas(env)?;
    let account_meta = resolved
        .iter()
        .map(|row| (row.account.clone(), row.metadata.clone()))
        .collect::<std::collections::BTreeMap<_, _>>();
    let current_processes = current_app_server_processes()?;
    let running_pids = current_processes
        .iter()
        .map(|(pid, _)| *pid)
        .collect::<std::collections::BTreeSet<_>>();
    let instances = discover_app_server_instances_with_processes(env, &current_processes)?;

    let mut account_rows = targets
        .into_iter()
        .map(|account| {
            let meta = account_meta
                .get(&account)
                .cloned()
                .unwrap_or_else(|| read_metadata(&env.metadata_file(&account)));
            Ok((
                account.clone(),
                AppServerUsageAccountRow {
                    label: rendered_display_name(&account, &meta, &resolved),
                    email: meta.email.to_ascii_lowercase(),
                    active: account == active,
                    touched: account == touched,
                    account,
                    ..AppServerUsageAccountRow::default()
                },
            ))
        })
        .collect::<Result<std::collections::BTreeMap<_, _>>>()?;

    let mut unassigned_discovered = Vec::new();
    for instance in instances {
        if !app_server_instance_is_live(&instance, &running_pids) {
            continue;
        }
        if instance.managed {
            let Some(row) = account_rows.get_mut(&instance.source_account) else {
                continue;
            };
            if app_server_instance_is_connection(&instance) {
                row.managed_live_socket_count += 1;
            } else {
                row.managed_instance_count += 1;
                match instance.transport.as_str() {
                    "stdio" => row.managed_stdio_count += 1,
                    "ws" => row.managed_ws_count += 1,
                    _ => {}
                }
                if instance.coverage == "listener" {
                    row.managed_listener_count += 1;
                }
            }
            row.managed_turn_count = row.managed_turn_count.saturating_add(instance.turn_count);
            row.managed_total_tokens = row
                .managed_total_tokens
                .saturating_add(instance.total_tokens);
        } else if include_discovered && !managed_only {
            unassigned_discovered.push(AppServerUsageDiscoveredRow {
                pid: instance.pid.unwrap_or_default(),
                transport: instance.transport.clone(),
                coverage: instance.coverage.clone(),
                listen_url: instance
                    .listen_url
                    .clone()
                    .unwrap_or_else(|| "stdio://".to_string()),
                label: instance.label.clone(),
            });
        }
    }

    let mut accounts = account_rows
        .into_values()
        .map(|mut row| {
            row.app_server_summary = render_app_server_summary(
                row.managed_live_socket_count,
                row.managed_listener_count,
                row.managed_instance_count,
            );
            row
        })
        .collect::<Vec<_>>();

    if active_only {
        accounts.retain(|row| {
            row.managed_live_socket_count > 0
                || row.managed_listener_count > 0
                || row.managed_instance_count > 0
        });
    }

    accounts.sort_by(|left, right| {
        (
            std::cmp::Reverse(left.managed_live_socket_count),
            std::cmp::Reverse(left.managed_listener_count),
            std::cmp::Reverse(left.managed_instance_count),
            left.label.to_ascii_lowercase(),
            left.account.to_ascii_lowercase(),
        )
            .cmp(&(
                std::cmp::Reverse(right.managed_live_socket_count),
                std::cmp::Reverse(right.managed_listener_count),
                std::cmp::Reverse(right.managed_instance_count),
                right.label.to_ascii_lowercase(),
                right.account.to_ascii_lowercase(),
            ))
    });
    unassigned_discovered.sort_by(|left, right| left.pid.cmp(&right.pid));

    let summary = AppServerUsageSummary {
        account_count: accounts.len(),
        active_account_count: accounts
            .iter()
            .filter(|row| row.managed_live_socket_count > 0 || row.managed_listener_count > 0)
            .count(),
        total_live_sockets: accounts
            .iter()
            .map(|row| row.managed_live_socket_count)
            .sum(),
        total_listeners: accounts.iter().map(|row| row.managed_listener_count).sum(),
        total_managed_instances: accounts.iter().map(|row| row.managed_instance_count).sum(),
        unmanaged_discovered_instances: unassigned_discovered.len() as u64,
    };

    Ok(AppServerUsageReport {
        generated_at: now_rfc3339(),
        accounts,
        unassigned_discovered,
        summary,
    })
}

pub(super) fn run_app_server_probe_command(
    env: &Env,
    all: bool,
    json_output: bool,
    force: bool,
    max_age_secs: u64,
    accounts: Vec<String>,
) -> Result<ExitCode> {
    let targets = app_server_probe_targets(env, all, &accounts)?;
    let mut probes = Vec::new();
    for target in targets {
        match load_or_refresh_app_server_probe(env, &target, force, max_age_secs) {
            Ok(probe) => probes.push(probe),
            Err(err) => probes.push(error_probe_record(env, &target, err.to_string())?),
        }
    }
    if json_output {
        println!("{}", serde_json::to_string_pretty(&probes)?);
    } else {
        for probe in &probes {
            let plan = probe
                .rate_limits
                .as_ref()
                .and_then(|limits| limits.plan_type.clone())
                .or_else(|| {
                    probe
                        .account
                        .as_ref()
                        .and_then(|account| account.plan_type.clone())
                })
                .unwrap_or_else(|| "unknown".to_string());
            let state = if probe.error.is_some() { "ERR" } else { "OK" };
            println!(
                "{}\t{}\t{}\t{}",
                probe.source_account, probe.label, plan, state
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) fn run_app_server_discover_command(env: &Env, json_output: bool) -> Result<ExitCode> {
    let instances = discover_app_server_instances(env)?;
    if json_output {
        println!("{}", serde_json::to_string_pretty(&instances)?);
    } else {
        for instance in instances {
            println!(
                "{}\t{}\t{}\t{}",
                instance.pid.unwrap_or_default(),
                instance.transport,
                instance.coverage,
                instance
                    .listen_url
                    .unwrap_or_else(|| "stdio://".to_string())
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn app_server_probe_targets(env: &Env, all: bool, accounts: &[String]) -> Result<Vec<String>> {
    if all {
        return visible_account_names(env);
    }
    if !accounts.is_empty() {
        return accounts
            .iter()
            .map(|account| resolve_account(env, account))
            .collect();
    }
    if let Some(active) = active_account(env) {
        return Ok(vec![active]);
    }
    visible_account_names(env)
}

pub(super) fn load_or_refresh_app_server_probe(
    env: &Env,
    account: &str,
    force: bool,
    max_age_secs: u64,
) -> Result<AppServerProbeRecord> {
    let path = probe_path(&env.base_home, account);
    if !force
        && let Some(cached) = load_probe(&path)?
        && probe_is_fresh(&cached, max_age_secs)
    {
        return Ok(cached);
    }
    refresh_app_server_probe(env, account)
}

pub(super) fn refresh_app_server_probe(env: &Env, account: &str) -> Result<AppServerProbeRecord> {
    let resolved = resolve_account(env, account)?;
    let probe = match run_live_app_server_probe(env, &resolved) {
        Ok(probe) => probe,
        Err(err) => error_probe_record(env, &resolved, err.to_string())?,
    };
    write_probe(&probe_path(&env.base_home, &resolved), &probe)?;
    Ok(probe)
}

pub(super) fn probe_is_fresh(probe: &AppServerProbeRecord, max_age_secs: u64) -> bool {
    let Some(fetched_at) = super::launch::parse_rfc3339_utc(&probe.fetched_at) else {
        return false;
    };
    let effective_max_age_secs = if probe.error.is_some() {
        max_age_secs.min(10)
    } else {
        max_age_secs
    };
    let age = Utc::now()
        .signed_duration_since(fetched_at)
        .num_seconds()
        .max(0) as u64;
    age <= effective_max_age_secs
}

fn run_live_app_server_probe(env: &Env, account: &str) -> Result<AppServerProbeRecord> {
    let meta = read_metadata(&env.metadata_file(account));
    let mut rpc = AppServerRpcSession::spawn(codex_env_command(env, account)?)?;
    rpc.initialize("cdx-wrapper", "0.1.0")?;

    let account_value = rpc.request("account/read", json!({ "refreshToken": false }))?;
    let rate_limits_value = rpc.request("account/rateLimits/read", json!({}))?;
    let thread_list_value = rpc.request(
        "thread/list",
        json!({
            "limit": 50,
            "archived": false,
            "sourceKinds": ["appServer"]
        }),
    )?;

    let mut probe = base_probe_record(account, &meta);
    probe.account = parse_account_snapshot(account_value.get("account"));
    probe.rate_limits = parse_rate_limits_snapshot(rate_limits_value.get("rateLimits"));
    probe.rate_limits_by_limit_id =
        parse_rate_limits_map(rate_limits_value.get("rateLimitsByLimitId"));
    probe.threads = parse_thread_list(thread_list_value.get("data"));
    if probe.rate_limits.is_none()
        && let Some(first) = probe.rate_limits_by_limit_id.values().next().cloned()
    {
        probe.rate_limits = Some(first);
    }
    update_metadata_from_probe(env, account, &meta, &probe)?;
    Ok(probe)
}

pub(super) fn update_metadata_from_probe(
    env: &Env,
    account: &str,
    existing: &Metadata,
    probe: &AppServerProbeRecord,
) -> Result<()> {
    let mut next = existing.clone();
    let mut cleared_stale_free_block = false;
    if let Some(account_snapshot) = &probe.account {
        if let Some(email) = &account_snapshot.email {
            next.email = email.clone();
        }
        if let Some(plan_type) = &account_snapshot.plan_type {
            next.last_known_plan_type = plan_type.clone();
            next.last_known_plan_tier = normalize_lane_key(plan_type);
            next.lane_key = normalize_lane_key(plan_type);
            next.lane_source = "app_server".to_string();
            next.lane_last_confirmed_at = probe.fetched_at.clone();
            next.last_plan_seen_at = probe.fetched_at.clone();
            let workspace = super::WorkspaceHint {
                key: next.workspace_key.clone(),
                title: next.workspace_title.clone(),
            };
            upsert_metadata_entitlement(
                &mut next,
                plan_type,
                &workspace,
                "app_server",
                &probe.fetched_at,
                plan_type,
            );
            if lane_is_paid(plan_type) {
                next.free_plan_since.clear();
                if next.route_blocked_reason.trim() == "free_plan" {
                    next.route_blocked_reason.clear();
                }
                cleared_stale_free_block = true;
            }
        }
    } else if let Some(rate_limits) = &probe.rate_limits
        && let Some(plan_type) = &rate_limits.plan_type
    {
        next.last_known_plan_type = plan_type.clone();
        next.last_known_plan_tier = normalize_lane_key(plan_type);
        next.lane_key = normalize_lane_key(plan_type);
        next.lane_source = "app_server".to_string();
        next.lane_last_confirmed_at = probe.fetched_at.clone();
        next.last_plan_seen_at = probe.fetched_at.clone();
        let workspace = super::WorkspaceHint {
            key: next.workspace_key.clone(),
            title: next.workspace_title.clone(),
        };
        upsert_metadata_entitlement(
            &mut next,
            plan_type,
            &workspace,
            "app_server",
            &probe.fetched_at,
            plan_type,
        );
        if lane_is_paid(plan_type) {
            next.free_plan_since.clear();
            if next.route_blocked_reason.trim() == "free_plan" {
                next.route_blocked_reason.clear();
            }
            cleared_stale_free_block = true;
        }
    }
    if !cleared_stale_free_block
        && next.route_blocked_reason.trim() == "free_plan"
        && lane_is_paid(&next.last_known_plan_type)
    {
        next.free_plan_since.clear();
        next.route_blocked_reason.clear();
    }
    if next.identity_key.is_empty() {
        next.identity_key = metadata_identity_key(&next);
    }
    super::inherit_canonical_lane_metadata(env, account, &mut next);
    next.entitlements = normalized_metadata_entitlements(&next);
    write_metadata(&env.metadata_file(account), &next)
}

fn error_probe_record(env: &Env, account: &str, error: String) -> Result<AppServerProbeRecord> {
    let resolved = resolve_account(env, account)?;
    let meta = read_metadata(&env.metadata_file(&resolved));
    let mut probe = base_probe_record(&resolved, &meta);
    probe.error = Some(error);
    Ok(probe)
}

fn base_probe_record(account: &str, meta: &Metadata) -> AppServerProbeRecord {
    AppServerProbeRecord {
        version: 1,
        source: "app_server_probe".to_string(),
        fetched_at: now_rfc3339(),
        source_account: account.to_string(),
        identity_key: metadata_identity_key(meta),
        lane_key: metadata_lane_key(meta),
        record_key: metadata_record_key(meta),
        email: meta.email.to_ascii_lowercase(),
        label: if meta.label.is_empty() {
            account.to_string()
        } else {
            meta.label.clone()
        },
        account_id: meta.account_id.clone(),
        account: None,
        rate_limits: None,
        rate_limits_by_limit_id: std::collections::BTreeMap::new(),
        threads: Vec::new(),
        error: None,
    }
}

pub(super) fn rate_window_has_expired_reset(window: Option<&AppServerRateWindow>) -> bool {
    let Some(window) = window else {
        return false;
    };
    let remaining = window.remaining_percent.unwrap_or(-1);
    if remaining != 0 {
        return false;
    }
    let Some(reset_at) = window.resets_at.as_deref() else {
        return false;
    };
    let Some(reset_at) = super::launch::parse_rfc3339_utc(reset_at) else {
        return false;
    };
    reset_at <= Utc::now()
}

pub(super) fn probe_should_refresh_after_reset(probe: &AppServerProbeRecord) -> bool {
    let Some(summary) = app_server_quota_summary_from_probe(probe) else {
        return false;
    };
    if summary.state != "STOP" {
        return false;
    }
    let Some(rate_limits) = best_app_server_rate_limits(probe) else {
        return false;
    };
    rate_window_has_expired_reset(rate_limits.primary.as_ref())
        || rate_window_has_expired_reset(rate_limits.secondary.as_ref())
}

#[cfg(test)]
pub(super) fn account_list_probe_refresh_override()
-> &'static std::sync::Mutex<Option<AppServerProbeRecord>> {
    use std::sync::{Mutex, OnceLock};

    static OVERRIDE: OnceLock<Mutex<Option<AppServerProbeRecord>>> = OnceLock::new();
    OVERRIDE.get_or_init(|| Mutex::new(None))
}

#[cfg(test)]
pub(super) fn test_set_account_list_probe_refresh_override(probe: AppServerProbeRecord) {
    *account_list_probe_refresh_override()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(probe);
}

#[cfg(test)]
pub(super) fn test_take_account_list_probe_refresh_override() -> Option<AppServerProbeRecord> {
    account_list_probe_refresh_override()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
}

#[cfg(test)]
pub(super) fn refresh_app_server_probe_for_account_list(
    env: &Env,
    account: &str,
) -> Result<AppServerProbeRecord> {
    if let Some(probe) = test_take_account_list_probe_refresh_override() {
        write_probe(&probe_path(&env.base_home, account), &probe)?;
        return Ok(probe);
    }
    refresh_app_server_probe(env, account)
}

#[cfg(not(test))]
pub(super) fn refresh_app_server_probe_for_account_list(
    env: &Env,
    account: &str,
) -> Result<AppServerProbeRecord> {
    refresh_app_server_probe(env, account)
}

pub(super) fn cached_or_missing_app_server_probe(
    env: &Env,
    account: &str,
) -> Option<AppServerProbeRecord> {
    let path = probe_path(&env.base_home, account);
    let cached = load_probe(&path).ok().flatten()?;
    if probe_should_refresh_after_reset(&cached) {
        return refresh_app_server_probe_for_account_list(env, account)
            .ok()
            .or(Some(cached));
    }
    Some(cached)
}

pub(super) fn app_server_probe_plan_type(probe: &AppServerProbeRecord) -> Option<String> {
    probe
        .account
        .as_ref()
        .and_then(|account| account.plan_type.clone())
        .or_else(|| best_app_server_rate_limits(probe).and_then(|limits| limits.plan_type.clone()))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub(super) fn app_server_quota_summary_from_probe(
    probe: &AppServerProbeRecord,
) -> Option<CachedQuotaSummary> {
    if probe.error.is_some() {
        return None;
    }

    let rate_limits = best_app_server_rate_limits(probe);
    let plan_type = rate_limits
        .and_then(|limits| limits.plan_type.as_deref())
        .or_else(|| {
            probe
                .account
                .as_ref()
                .and_then(|account| account.plan_type.as_deref())
        })
        .unwrap_or_default()
        .to_ascii_lowercase();

    let five_remaining = rate_limits
        .and_then(|limits| limits.primary.as_ref())
        .and_then(|window| window.remaining_percent)
        .unwrap_or(-1);
    let seven_remaining = rate_limits
        .and_then(|limits| limits.secondary.as_ref())
        .and_then(|window| window.remaining_percent)
        .unwrap_or(-1);

    let has_live_quota = five_remaining >= 0 || seven_remaining >= 0;
    if !has_live_quota && plan_type != "free" {
        return None;
    }

    let state = if plan_type == "free" {
        "FREE"
    } else if five_remaining == 0 || seven_remaining == 0 {
        "STOP"
    } else if (0..=10).contains(&five_remaining) || (0..=10).contains(&seven_remaining) {
        "WARN"
    } else {
        "OK"
    };

    Some(CachedQuotaSummary {
        state: state.to_string(),
        five_remaining,
        seven_remaining,
        five_reset_at: rate_limits
            .and_then(|limits| limits.primary.as_ref())
            .and_then(|window| window.resets_at.clone()),
        seven_reset_at: rate_limits
            .and_then(|limits| limits.secondary.as_ref())
            .and_then(|window| window.resets_at.clone()),
        evidence_level: "app_server_live".to_string(),
        verified_at: Some(probe.fetched_at.clone()),
    })
}

pub(super) fn best_app_server_rate_limits(
    probe: &AppServerProbeRecord,
) -> Option<&AppServerRateLimitSnapshot> {
    let direct = probe.rate_limits.as_ref();
    let map_best = probe
        .rate_limits_by_limit_id
        .values()
        .max_by(|left, right| {
            app_server_rate_limits_rank(left).cmp(&app_server_rate_limits_rank(right))
        });
    match (direct, map_best) {
        (Some(direct), Some(best)) => {
            if app_server_rate_limits_rank(best) > app_server_rate_limits_rank(direct) {
                Some(best)
            } else {
                Some(direct)
            }
        }
        (Some(direct), None) => Some(direct),
        (None, Some(best)) => Some(best),
        (None, None) => None,
    }
}

fn app_server_rate_limits_rank(rate_limits: &AppServerRateLimitSnapshot) -> (i32, i32, i32, i32) {
    let plan = rate_limits.plan_type.as_deref().unwrap_or_default();
    let plan_rank = match plan {
        "business" => 4,
        "team" => 3,
        "plus" => 2,
        "free" => 1,
        _ => 0,
    };
    let has_secondary = rate_limits
        .secondary
        .as_ref()
        .and_then(|window| window.remaining_percent)
        .is_some() as i32;
    let secondary_remaining = rate_limits
        .secondary
        .as_ref()
        .and_then(|window| window.remaining_percent)
        .unwrap_or(-1) as i32;
    let primary_remaining = rate_limits
        .primary
        .as_ref()
        .and_then(|window| window.remaining_percent)
        .unwrap_or(-1) as i32;
    (
        plan_rank,
        has_secondary,
        secondary_remaining,
        primary_remaining,
    )
}

struct AppServerRpcSession {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl AppServerRpcSession {
    fn spawn(mut command: Command) -> Result<Self> {
        let mut child = command
            .args(["-s", "read-only", "-a", "untrusted", "app-server"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to start codex app-server probe")?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("missing probe stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("missing probe stdout"))?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
        })
    }

    fn initialize(&mut self, client_name: &str, client_version: &str) -> Result<()> {
        let _ = self.request(
            "initialize",
            json!({
                "clientInfo": {
                    "name": client_name,
                    "version": client_version,
                },
                "capabilities": Value::Null,
            }),
        )?;
        self.notify("initialized", json!({}))
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send_payload(json!({
            "id": id,
            "method": method,
            "params": params,
        }))?;
        loop {
            let message = self.read_message()?;
            if message.get("method").is_some() && message.get("id").is_none() {
                continue;
            }
            if message.get("id").and_then(super::launch::value_as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                bail!(
                    "app-server {method} failed: {}",
                    super::launch::value_to_compact_string(error)
                );
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send_payload(json!({
            "method": method,
            "params": params,
        }))
    }

    fn send_payload(&mut self, payload: Value) -> Result<()> {
        self.stdin
            .write_all(serde_json::to_string(&payload)?.as_bytes())?;
        self.stdin.write_all(b"\n")?;
        self.stdin.flush()?;
        Ok(())
    }

    fn read_message(&mut self) -> Result<Value> {
        let mut line = String::new();
        loop {
            line.clear();
            let read = self.stdout.read_line(&mut line)?;
            if read == 0 {
                bail!("codex app-server probe closed stdout");
            }
            if line.trim().is_empty() {
                continue;
            }
            return serde_json::from_str(line.trim_end())
                .context("failed to parse app-server JSON-RPC message");
        }
    }
}

impl Drop for AppServerRpcSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
