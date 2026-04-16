use std::collections::BTreeMap;
use std::fs;
use std::process::Command;
use std::process::Stdio;

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{
    Env,
    accounts::Account,
    activity::{self, ActivityUsage},
    app_server_usage::{self, AppServerUsage},
    cliproxy::{UsageAccount, UsageSnapshot},
    ensure_parent,
    process_usage::{self, ProcessUsage},
    sessions::{self, SessionUsage},
};
use crate::app_server::{AppServerProbeRecord, AppServerRateLimitSnapshot, load_probe, probe_path};

const PRIMARY_SLACK_PERCENT: i64 = 20;
const WEEKLY_SLACK_PERCENT: i64 = 20;
const CDX_PRIMARY_SLACK_PERCENT: i64 = 15;
const CDX_WEEKLY_SLACK_PERCENT: i64 = 30;
const APP_SERVER_PROBE_MAX_AGE_SECS: u64 = 90;
const APP_SERVER_ERROR_PROBE_MAX_AGE_SECS: u64 = 10;
const APP_SERVER_PRESELECTION_REFRESH_LIMIT: usize = 4;
// A cliproxy `snapshot_at` older than this is too stale to be the sole
// evidence that an account is on the free plan — trust only fresher rows
// to reject a candidate as free. Matches the nightly refresh cadence
// with enough headroom to tolerate a missed run.
const SNAPSHOT_FREE_PLAN_MAX_AGE_SECS: i64 = 6 * 60 * 60;
// `metadata.lane_last_confirmed_at` older than this is treated as not a
// live free-plan signal either; an account can upgrade since that stamp
// was written.
const METADATA_FREE_PLAN_MAX_AGE_SECS: i64 = 24 * 60 * 60;
const CDX_ROTATION_BUCKET: &str = "cdx-fresh-launch";
const CDXR_ROTATION_BUCKET: &str = "cdxr-resume-launch";
const SAFE_FRONTIER_MAX_LIMIT: usize = 8;
const ROUTING_TRUST_DECAY_SECS: i64 = 30 * 24 * 60 * 60;
const PROCESS_WEIGHT_PERCENT: u64 = 20;
const SESSION_WEIGHT_PERCENT: u64 = 10;
const ACTIVITY_WEIGHT_PERCENT: u64 = 5;
const APP_SERVER_WEIGHT_PERCENT: u64 = 50;
const TOTAL_TOKENS_WEIGHT_PERCENT: u64 = 10;
const MANAGED_TOKENS_WEIGHT_PERCENT: u64 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectionMode {
    Fresh,
    Resume,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    Healthy,
    Limited,
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub account: Account,
    pub usage: Option<UsageAccount>,
    pub process_usage: ProcessUsage,
    pub session_usage: SessionUsage,
    pub activity_usage: ActivityUsage,
    pub app_server_usage: AppServerUsage,
    pub health: Health,
    pub primary_remaining: i64,
    pub weekly_remaining: i64,
    pub total_tokens: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct RoundRobinState {
    #[serde(default)]
    positions: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, Default)]
struct AppServerQuotaUsage {
    is_free_plan: bool,
    health: Option<Health>,
    primary_remaining: Option<i64>,
    weekly_remaining: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct RoutingMemory {
    #[serde(default)]
    accounts: BTreeMap<String, RoutingAccountMemory>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct RoutingAccountMemory {
    #[serde(default)]
    trust_score_milli: i64,
    #[serde(default)]
    launch_count: u64,
    #[serde(default)]
    success_count: u64,
    #[serde(default)]
    failure_count: u64,
    #[serde(default)]
    last_selected_at: String,
    #[serde(default)]
    last_success_at: String,
    #[serde(default)]
    last_failure_at: String,
}

#[derive(Clone, Debug, Default)]
struct RuntimeLoadExtrema {
    process_max: u64,
    session_max: u64,
    activity_max: u64,
    app_server_max: u64,
    total_tokens_max: i64,
    managed_tokens_max: u64,
}

pub fn build_candidates(
    env: &Env,
    accounts: Vec<Account>,
    snapshot: &UsageSnapshot,
) -> Vec<Candidate> {
    let app_quota_usage = load_app_server_quota_usage(env, &accounts);
    build_candidates_with_runtime_usage(
        env,
        accounts,
        snapshot,
        &app_quota_usage,
        &app_server_usage::load(),
        &process_usage::load_process_usage(env),
        &sessions::load_session_usage(env).unwrap_or_default(),
        &activity::load_activity_usage(env),
    )
}

#[allow(clippy::too_many_arguments)]
fn build_candidates_with_runtime_usage(
    _env: &Env,
    accounts: Vec<Account>,
    snapshot: &UsageSnapshot,
    app_quota_usage: &BTreeMap<String, AppServerQuotaUsage>,
    app_usage: &BTreeMap<String, AppServerUsage>,
    process_usage: &BTreeMap<String, ProcessUsage>,
    session_usage: &BTreeMap<String, SessionUsage>,
    activity_usage: &BTreeMap<String, ActivityUsage>,
) -> Vec<Candidate> {
    let by_source = snapshot
        .accounts
        .iter()
        .map(|row| (row.source_account.clone(), row.clone()))
        .collect::<BTreeMap<_, _>>();

    let mut out = accounts
        .into_iter()
        .filter_map(|account| {
            let usage = by_source
                .get(&account.key)
                .cloned()
                .or_else(|| by_source.get(&account.metadata.source_account).cloned());
            let snapshot_plan_type = usage
                .as_ref()
                .map(|row| normalize_plan_type(&row.quota.plan_type))
                .unwrap_or_default();
            let snapshot_primary_remaining = usage
                .as_ref()
                .and_then(|row| row.quota.primary_window.as_ref())
                .map(|w| w.remaining_percent)
                .unwrap_or(-1);
            let snapshot_weekly_remaining = usage
                .as_ref()
                .and_then(|row| row.quota.secondary_window.as_ref())
                .map(|w| w.remaining_percent)
                .unwrap_or(-1);
            let snapshot_health = match usage.as_ref() {
                Some(row)
                    if row.quota.allowed
                        && !row.quota.limit_reached
                        && has_headroom(row.quota.primary_window.as_ref())
                        && has_headroom(row.quota.secondary_window.as_ref()) =>
                {
                    Health::Healthy
                }
                Some(_) => Health::Limited,
                None => Health::Unknown,
            };
            let metadata_plan_type = normalize_plan_type(&account.metadata.lane_key);
            let app_quota = app_quota_usage.get(&account.key);
            let app_server_free = app_quota.is_some_and(|quota| quota.is_free_plan);
            let snapshot_free = snapshot_plan_type == "free"
                && snapshot_row_is_fresh_for_free_signal(usage.as_ref(), snapshot);
            let metadata_free =
                metadata_plan_type == "free" && metadata_free_signal_is_fresh(&account.metadata);
            if app_server_free || (app_quota.is_none() && (snapshot_free || metadata_free)) {
                return None;
            }
            let primary_remaining = app_quota
                .and_then(|quota| quota.primary_remaining)
                .unwrap_or(snapshot_primary_remaining);
            let weekly_remaining = app_quota
                .and_then(|quota| quota.weekly_remaining)
                .unwrap_or(snapshot_weekly_remaining);
            let health = app_quota
                .and_then(|quota| quota.health.clone())
                .unwrap_or(snapshot_health);
            let total_tokens = usage.as_ref().map(|row| row.total_tokens).unwrap_or(0);
            let app_server_usage = app_usage.get(&account.key).cloned().unwrap_or_default();
            let process_usage = process_usage.get(&account.key).cloned().unwrap_or_default();
            let session_usage = session_usage.get(&account.key).cloned().unwrap_or_default();
            let activity_usage = activity_usage
                .get(&account.key)
                .cloned()
                .unwrap_or_default();
            Some(Candidate {
                account,
                usage,
                process_usage,
                session_usage,
                activity_usage,
                app_server_usage,
                health,
                primary_remaining,
                weekly_remaining,
                total_tokens,
            })
        })
        .collect::<Vec<_>>();

    out.sort_by(|a, b| a.account.key.cmp(&b.account.key));
    out
}

pub fn select_account(env: &Env, candidates: &[Candidate]) -> Result<Option<Candidate>> {
    select_account_internal(env, candidates, None, SelectionMode::Fresh)
}

pub fn select_account_for_resume(env: &Env, candidates: &[Candidate]) -> Result<Option<Candidate>> {
    let avoid_account = load_marker_account(&env.accounts_root.join(".touched_account"));
    select_account_internal(
        env,
        candidates,
        avoid_account.as_deref(),
        SelectionMode::Resume,
    )
}

#[allow(clippy::if_same_then_else, clippy::redundant_locals)]
fn select_account_internal(
    env: &Env,
    candidates: &[Candidate],
    avoid_account: Option<&str>,
    mode: SelectionMode,
) -> Result<Option<Candidate>> {
    let prefer_native_pool = matches!(mode, SelectionMode::Fresh | SelectionMode::Resume);
    let routing_memory = load_routing_memory(env);
    if prefer_native_pool {
        let mut full_native_pool = candidates
            .iter()
            .filter(|candidate| candidate.health != Health::Limited)
            .filter(|candidate| candidate_is_native_fresh_login(candidate))
            .cloned()
            .collect::<Vec<_>>();
        if full_native_pool.len() >= 3 {
            let load_extrema = runtime_load_extrema(&full_native_pool);
            full_native_pool.sort_by(|a, b| {
                health_rank(&b.health)
                    .cmp(&health_rank(&a.health))
                    .then_with(|| {
                        candidate_routing_score(&routing_memory, b)
                            .cmp(&candidate_routing_score(&routing_memory, a))
                    })
                    .then_with(|| b.primary_remaining.cmp(&a.primary_remaining))
                    .then_with(|| b.weekly_remaining.cmp(&a.weekly_remaining))
                    .then_with(|| {
                        runtime_weighted_score(a, &load_extrema)
                            .cmp(&runtime_weighted_score(b, &load_extrema))
                    })
                    .then_with(|| a.total_tokens.cmp(&b.total_tokens))
                    .then_with(|| a.account.key.cmp(&b.account.key))
            });
            let (primary_slack, weekly_slack) = if matches!(mode, SelectionMode::Resume) {
                (CDX_PRIMARY_SLACK_PERCENT, CDX_WEEKLY_SLACK_PERCENT)
            } else {
                (CDX_PRIMARY_SLACK_PERCENT, CDX_WEEKLY_SLACK_PERCENT)
            };
            let frontier = headroom_frontier(&full_native_pool, primary_slack, weekly_slack);
            if frontier.len() >= 2 {
                full_native_pool = frontier;
            }
            if let Some(avoid_account) = avoid_account {
                if full_native_pool.len() > 1
                    && full_native_pool
                        .iter()
                        .any(|candidate| candidate.account.key == avoid_account)
                {
                    let preferred = full_native_pool
                        .iter()
                        .filter(|candidate| candidate.account.key != avoid_account)
                        .cloned()
                        .collect::<Vec<_>>();
                    if !preferred.is_empty() {
                        full_native_pool = preferred;
                    }
                }
            }
            if matches!(mode, SelectionMode::Resume) {
                let frontier_limit =
                    effective_safe_frontier_limit(full_native_pool.len(), SAFE_FRONTIER_MAX_LIMIT);
                return select_from_rotation_bucket(
                    env,
                    full_native_pool,
                    CDXR_ROTATION_BUCKET,
                    frontier_limit,
                );
            }
            let frontier_limit =
                effective_safe_frontier_limit(full_native_pool.len(), SAFE_FRONTIER_MAX_LIMIT);
            return select_from_rotation_bucket(
                env,
                full_native_pool,
                CDX_ROTATION_BUCKET,
                frontier_limit,
            );
        }
    }

    let mut healthy = candidates
        .iter()
        .filter(|c| c.health == Health::Healthy)
        .cloned()
        .collect::<Vec<_>>();

    if prefer_native_pool {
        let native_healthy = healthy
            .iter()
            .filter(|candidate| candidate_is_native_fresh_login(candidate))
            .cloned()
            .collect::<Vec<_>>();
        if native_healthy.len() >= 2 {
            healthy = native_healthy;
        }
    }

    healthy.sort_by(|a, b| {
        b.primary_remaining
            .cmp(&a.primary_remaining)
            .then_with(|| b.weekly_remaining.cmp(&a.weekly_remaining))
            .then_with(|| a.total_tokens.cmp(&b.total_tokens))
            .then_with(|| a.account.key.cmp(&b.account.key))
    });

    if healthy.is_empty() {
        let fallback = candidates
            .iter()
            .filter(|c| c.health != Health::Limited)
            .cloned()
            .collect::<Vec<_>>();
        if prefer_native_pool {
            let preferred = fallback
                .iter()
                .filter(|candidate| candidate_is_native_fresh_login(candidate))
                .cloned()
                .collect::<Vec<_>>();
            let pool = if preferred.is_empty() {
                &fallback
            } else {
                &preferred
            };
            return Ok(pool
                .iter()
                .min_by(|a, b| a.total_tokens.cmp(&b.total_tokens))
                .cloned());
        }
        return Ok(fallback
            .iter()
            .min_by(|a, b| a.total_tokens.cmp(&b.total_tokens))
            .cloned());
    }

    let top_primary = healthy[0].primary_remaining.max(0);
    let top_weekly = healthy[0].weekly_remaining.max(0);
    let (primary_slack, weekly_slack) = if prefer_native_pool {
        (CDX_PRIMARY_SLACK_PERCENT, CDX_WEEKLY_SLACK_PERCENT)
    } else {
        (PRIMARY_SLACK_PERCENT, WEEKLY_SLACK_PERCENT)
    };
    let mut pool = healthy
        .iter()
        .filter(|&c| {
            (top_primary - c.primary_remaining.max(0)) <= primary_slack
                && (top_weekly - c.weekly_remaining.max(0)) <= weekly_slack
        })
        .cloned()
        .collect::<Vec<_>>();

    let desired_frontier_len = healthy.len();

    if pool.len() >= 2 && pool.len() < desired_frontier_len {
        let existing = pool
            .iter()
            .map(|candidate| candidate.account.key.clone())
            .collect::<std::collections::BTreeSet<_>>();
        let needed = desired_frontier_len.saturating_sub(pool.len());
        let supplemental = healthy
            .iter()
            .filter(|candidate| !existing.contains(&candidate.account.key))
            .cloned()
            .collect::<Vec<_>>();
        pool.extend(supplemental.into_iter().take(needed));
    }

    if prefer_native_pool {
        let native_pool = pool
            .iter()
            .filter(|candidate| candidate_is_native_fresh_login(candidate))
            .cloned()
            .collect::<Vec<_>>();
        if native_pool.len() >= 2 {
            pool = native_pool;
        }
    }

    let load_extrema = runtime_load_extrema(&pool);
    pool.sort_by(|a, b| {
        candidate_routing_score(&routing_memory, b)
            .cmp(&candidate_routing_score(&routing_memory, a))
            .then_with(|| {
                runtime_weighted_score(a, &load_extrema)
                    .cmp(&runtime_weighted_score(b, &load_extrema))
            })
            .then_with(|| b.primary_remaining.cmp(&a.primary_remaining))
            .then_with(|| b.weekly_remaining.cmp(&a.weekly_remaining))
            .then_with(|| a.account.key.cmp(&b.account.key))
    });

    let mut pool = pool;
    pool.sort_by(|a, b| {
        candidate_routing_score(&routing_memory, b)
            .cmp(&candidate_routing_score(&routing_memory, a))
            .then_with(|| process_load(a).cmp(&process_load(b)))
            .then_with(|| session_load(a).cmp(&session_load(b)))
            .then_with(|| activity_load(a).cmp(&activity_load(b)))
            .then_with(|| app_server_load(a).cmp(&app_server_load(b)))
            .then_with(|| a.total_tokens.cmp(&b.total_tokens))
            .then_with(|| {
                a.app_server_usage
                    .managed_tokens
                    .cmp(&b.app_server_usage.managed_tokens)
            })
            .then_with(|| b.primary_remaining.cmp(&a.primary_remaining))
            .then_with(|| b.weekly_remaining.cmp(&a.weekly_remaining))
            .then_with(|| a.account.key.cmp(&b.account.key))
    });

    let frontier_len = pool.len();
    pool.truncate(frontier_len);

    if let Some(avoid_account) = avoid_account {
        if pool.len() > 1
            && pool
                .iter()
                .any(|candidate| candidate.account.key == avoid_account)
        {
            let preferred = pool
                .iter()
                .filter(|candidate| candidate.account.key != avoid_account)
                .cloned()
                .collect::<Vec<_>>();
            if !preferred.is_empty() {
                pool = preferred;
            }
        }
    }

    if pool.len() == 1 {
        return Ok(pool.into_iter().next());
    }

    if matches!(mode, SelectionMode::Resume) {
        let frontier_limit = effective_safe_frontier_limit(pool.len(), SAFE_FRONTIER_MAX_LIMIT);
        return select_from_rotation_bucket(env, pool, CDXR_ROTATION_BUCKET, frontier_limit);
    }

    let frontier_limit = effective_safe_frontier_limit(pool.len(), SAFE_FRONTIER_MAX_LIMIT);
    select_from_rotation_bucket(env, pool, CDX_ROTATION_BUCKET, frontier_limit)
}

fn headroom_frontier(pool: &[Candidate], primary_slack: i64, weekly_slack: i64) -> Vec<Candidate> {
    let Some(top) = pool.first() else {
        return Vec::new();
    };
    let top_primary = top.primary_remaining.max(0);
    let top_weekly = top.weekly_remaining.max(0);
    pool.iter()
        .filter(|candidate| {
            (top_primary - candidate.primary_remaining.max(0)) <= primary_slack
                && (top_weekly - candidate.weekly_remaining.max(0)) <= weekly_slack
        })
        .cloned()
        .collect()
}

fn select_from_rotation_bucket(
    env: &Env,
    mut pool: Vec<Candidate>,
    bucket: &str,
    frontier_limit: usize,
) -> Result<Option<Candidate>> {
    if pool.is_empty() {
        return Ok(None);
    }
    let frontier_len = pool.len().min(frontier_limit.max(1));
    pool.truncate(frontier_len);
    let idle_pool = pool
        .iter()
        .filter(|candidate| !candidate_is_currently_busy(candidate))
        .cloned()
        .collect::<Vec<_>>();
    if !idle_pool.is_empty() {
        pool = idle_pool;
    }
    let mut rr = load_rr_state(env);
    let next = rr.positions.get(bucket).copied().unwrap_or(0) % pool.len();
    rr.positions.insert(bucket.to_string(), next + 1);
    save_rr_state(env, &rr)?;
    Ok(pool.get(next).cloned())
}

fn effective_safe_frontier_limit(pool_len: usize, frontier_limit: usize) -> usize {
    if pool_len == 0 {
        1
    } else {
        pool_len.min(frontier_limit.max(1))
    }
}

fn candidate_is_native_fresh_login(candidate: &Candidate) -> bool {
    let auth_source = candidate
        .account
        .metadata
        .auth_source
        .trim()
        .to_ascii_lowercase();
    candidate.account.metadata.imported_from.trim().is_empty()
        && matches!(auth_source.as_str(), "fresh_login" | "native_login")
}

fn routing_memory_path(env: &Env) -> std::path::PathBuf {
    env.shared_codex_dir
        .join("cache")
        .join("cdx-routing-memory.json")
}

fn load_routing_memory(env: &Env) -> RoutingMemory {
    let path = routing_memory_path(env);
    let Ok(contents) = fs::read_to_string(path) else {
        return RoutingMemory::default();
    };
    serde_json::from_str(&contents).unwrap_or_default()
}

fn save_routing_memory(env: &Env, memory: &RoutingMemory) -> Result<()> {
    let path = routing_memory_path(env);
    ensure_parent(&path)?;
    crate::atomic_write::atomic_write_bytes(&path, &serde_json::to_vec_pretty(memory)?)
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339()
}

pub fn record_routing_launch(env: &Env, account: &str) -> Result<()> {
    let path = routing_memory_path(env);
    crate::atomic_write::with_exclusive_lock(&path, || {
        let mut memory = load_routing_memory(env);
        let entry = memory.accounts.entry(account.to_string()).or_default();
        entry.launch_count += 1;
        entry.last_selected_at = now_rfc3339();
        save_routing_memory(env, &memory)
    })
}

pub fn record_routing_exit_code(env: &Env, account: &str, code: Option<i32>) -> Result<()> {
    let Some(code) = code else {
        return Ok(());
    };
    // 130 = SIGINT (Ctrl-C), 143 = SIGTERM. Neither is evidence the
    // account itself misbehaved, so they must not move the trust score.
    if code == 130 || code == 143 {
        return Ok(());
    }

    // Differentiate between codes that commonly mean "the user quit or
    // the command returned a non-zero status that isn't a routing
    // failure" (1 / 2) from codes that strongly suggest a real problem
    // with the account (anything else). The old unconditional -180
    // penalty could wipe out more than a successful run's worth of
    // trust on a single user-driven quit, which made cdx flap away
    // from perfectly healthy accounts.
    let trust_delta = match code {
        0 => 120,
        1 | 2 => -45,
        _ => -120,
    };

    let path = routing_memory_path(env);
    crate::atomic_write::with_exclusive_lock(&path, || {
        let mut memory = load_routing_memory(env);
        let entry = memory.accounts.entry(account.to_string()).or_default();
        let now = now_rfc3339();
        if code == 0 {
            entry.success_count += 1;
            entry.last_success_at = now;
        } else {
            entry.failure_count += 1;
            entry.last_failure_at = now;
        }
        entry.trust_score_milli = (entry.trust_score_milli + trust_delta).clamp(-1000, 1000);
        save_routing_memory(env, &memory)
    })
}

fn routing_account_memory<'a>(
    memory: &'a RoutingMemory,
    candidate: &Candidate,
) -> Option<&'a RoutingAccountMemory> {
    memory.accounts.get(&candidate.account.key).or_else(|| {
        memory
            .accounts
            .get(&candidate.account.metadata.source_account)
    })
}

fn routing_account_last_event_at(entry: &RoutingAccountMemory) -> Option<DateTime<Utc>> {
    [
        entry.last_success_at.as_str(),
        entry.last_failure_at.as_str(),
        entry.last_selected_at.as_str(),
    ]
    .into_iter()
    .filter(|value| !value.trim().is_empty())
    .filter_map(|value| DateTime::parse_from_rfc3339(value).ok())
    .map(|stamp| stamp.with_timezone(&Utc))
    .max()
}

fn decayed_trust_score(entry: &RoutingAccountMemory) -> i64 {
    if entry.trust_score_milli == 0 {
        return 0;
    }
    let Some(last_event_at) = routing_account_last_event_at(entry) else {
        return entry.trust_score_milli;
    };
    let age_secs = Utc::now()
        .signed_duration_since(last_event_at)
        .num_seconds()
        .max(0);
    if age_secs >= ROUTING_TRUST_DECAY_SECS {
        return 0;
    }
    let remaining = ROUTING_TRUST_DECAY_SECS - age_secs;
    entry.trust_score_milli * remaining / ROUTING_TRUST_DECAY_SECS
}

fn candidate_recent_selection_penalty(memory: &RoutingMemory, candidate: &Candidate) -> i64 {
    let Some(entry) = routing_account_memory(memory, candidate) else {
        return 0;
    };
    let Ok(selected_at) = DateTime::parse_from_rfc3339(&entry.last_selected_at) else {
        return 0;
    };
    let age_secs = Utc::now()
        .signed_duration_since(selected_at.with_timezone(&Utc))
        .num_seconds()
        .max(0);
    if age_secs <= 30 {
        1_500
    } else if age_secs <= 120 {
        900
    } else if age_secs <= 600 {
        300
    } else {
        0
    }
}

fn candidate_is_currently_busy(candidate: &Candidate) -> bool {
    candidate.process_usage.live_processes > 0
        || candidate.session_usage.hot_sessions > 0
        || candidate.session_usage.warm_sessions > 0
        || candidate.app_server_usage.live_sockets > 0
        || candidate.app_server_usage.listeners > 0
        || candidate.app_server_usage.managed_instances > 0
}

fn candidate_busy_penalty(candidate: &Candidate) -> i64 {
    if !candidate_is_currently_busy(candidate) {
        return 0;
    }
    (candidate.process_usage.live_processes as i64 * 2_000)
        + (candidate.session_usage.hot_sessions as i64 * 900)
        + (candidate.session_usage.warm_sessions as i64 * 250)
        + (candidate.app_server_usage.live_sockets as i64 * 500)
        + (candidate.app_server_usage.listeners as i64 * 150)
        + (candidate.app_server_usage.managed_instances as i64 * 75)
}

fn candidate_quota_risk_penalty(candidate: &Candidate) -> i64 {
    let primary_penalty = match candidate.primary_remaining {
        value if value < 0 => 0,
        0..=5 => 1_800,
        6..=15 => 900,
        16..=30 => 300,
        _ => 0,
    };
    let weekly_penalty = match candidate.weekly_remaining {
        value if value < 0 => 0,
        0..=5 => 2_200,
        6..=15 => 1_400,
        16..=25 => 700,
        26..=40 => 250,
        _ => 0,
    };
    primary_penalty + weekly_penalty
}

fn candidate_app_server_token_penalty(candidate: &Candidate) -> i64 {
    (candidate.app_server_usage.managed_tokens as i64 / 2).min(1_000)
}

fn candidate_routing_score(memory: &RoutingMemory, candidate: &Candidate) -> i64 {
    let trust_score = routing_account_memory(memory, candidate)
        .map(decayed_trust_score)
        .unwrap_or_default();
    trust_score
        - candidate_recent_selection_penalty(memory, candidate)
        - candidate_busy_penalty(candidate)
        - candidate_quota_risk_penalty(candidate)
        - candidate_app_server_token_penalty(candidate)
}

fn health_rank(health: &Health) -> i32 {
    match health {
        Health::Healthy => 2,
        Health::Unknown => 1,
        Health::Limited => 0,
    }
}

fn load_marker_account(path: &std::path::Path) -> Option<String> {
    fs::read_to_string(path).ok().and_then(|text| {
        let key = text.trim();
        (!key.is_empty()).then(|| key.to_string())
    })
}

fn process_load(candidate: &Candidate) -> u64 {
    candidate
        .process_usage
        .live_processes
        .saturating_mul(10_000)
}

fn session_load(candidate: &Candidate) -> u64 {
    candidate
        .session_usage
        .hot_sessions
        .saturating_mul(1_000)
        .saturating_add(candidate.session_usage.warm_sessions.saturating_mul(100))
        .saturating_add(candidate.session_usage.pinned_sessions.saturating_mul(10))
}

fn app_server_load(candidate: &Candidate) -> u64 {
    candidate
        .app_server_usage
        .live_sockets
        .saturating_mul(100)
        .saturating_add(candidate.app_server_usage.listeners.saturating_mul(10))
        .saturating_add(candidate.app_server_usage.managed_instances)
}

fn activity_load(candidate: &Candidate) -> u64 {
    candidate
        .activity_usage
        .hot_events
        .saturating_mul(100)
        .saturating_add(candidate.activity_usage.warm_events.saturating_mul(10))
}

fn runtime_load_extrema(pool: &[Candidate]) -> RuntimeLoadExtrema {
    let mut extrema = RuntimeLoadExtrema::default();
    for candidate in pool {
        extrema.process_max = extrema.process_max.max(process_load(candidate));
        extrema.session_max = extrema.session_max.max(session_load(candidate));
        extrema.activity_max = extrema.activity_max.max(activity_load(candidate));
        extrema.app_server_max = extrema.app_server_max.max(app_server_load(candidate));
        extrema.total_tokens_max = extrema.total_tokens_max.max(candidate.total_tokens);
        extrema.managed_tokens_max = extrema
            .managed_tokens_max
            .max(candidate.app_server_usage.managed_tokens);
    }
    extrema
}

fn weighted_component(load: u64, max_load: u64, weight_percent: u64) -> u64 {
    if max_load == 0 || weight_percent == 0 {
        0
    } else {
        load.saturating_mul(weight_percent).saturating_mul(1_000) / max_load
    }
}

fn weighted_component_i64(load: i64, max_load: i64, weight_percent: u64) -> u64 {
    if max_load <= 0 || weight_percent == 0 {
        0
    } else {
        let safe_load = load.max(0) as u64;
        safe_load
            .saturating_mul(weight_percent)
            .saturating_mul(1_000)
            / (max_load as u64)
    }
}

fn runtime_weighted_score(candidate: &Candidate, extrema: &RuntimeLoadExtrema) -> u64 {
    weighted_component(
        process_load(candidate),
        extrema.process_max,
        PROCESS_WEIGHT_PERCENT,
    )
    .saturating_add(weighted_component(
        session_load(candidate),
        extrema.session_max,
        SESSION_WEIGHT_PERCENT,
    ))
    .saturating_add(weighted_component(
        activity_load(candidate),
        extrema.activity_max,
        ACTIVITY_WEIGHT_PERCENT,
    ))
    .saturating_add(weighted_component(
        app_server_load(candidate),
        extrema.app_server_max,
        APP_SERVER_WEIGHT_PERCENT,
    ))
    .saturating_add(weighted_component_i64(
        candidate.total_tokens,
        extrema.total_tokens_max,
        TOTAL_TOKENS_WEIGHT_PERCENT,
    ))
    .saturating_add(weighted_component(
        candidate.app_server_usage.managed_tokens,
        extrema.managed_tokens_max,
        MANAGED_TOKENS_WEIGHT_PERCENT,
    ))
}

fn load_app_server_quota_usage(
    env: &Env,
    accounts: &[Account],
) -> BTreeMap<String, AppServerQuotaUsage> {
    refresh_bounded_app_server_probes(env, accounts);
    accounts
        .iter()
        .filter_map(|account| {
            let path = probe_path(&env.base_home, &account.key);
            let probe = load_probe(&path).ok().flatten()?;
            Some((
                account.key.clone(),
                app_server_quota_usage_from_probe(&probe),
            ))
        })
        .filter(|(_, usage)| usage.health.is_some())
        .collect()
}

fn refresh_bounded_app_server_probes(env: &Env, accounts: &[Account]) {
    let refresh_targets = accounts
        .iter()
        .filter_map(|account| {
            let path = probe_path(&env.base_home, &account.key);
            let probe = load_probe(&path).ok().flatten();
            if probe.as_ref().is_some_and(probe_is_fresh_for_selector) {
                None
            } else {
                Some(account.key.clone())
            }
        })
        .take(APP_SERVER_PRESELECTION_REFRESH_LIMIT)
        .collect::<Vec<_>>();

    if refresh_targets.is_empty() {
        return;
    }

    let Some(binary) = codex_account_binary() else {
        return;
    };
    let _ = spawn_app_server_probe_refresh(&binary, &refresh_targets);
}

fn codex_account_binary() -> Option<std::path::PathBuf> {
    which::which("codex-account").ok()
}

fn spawn_app_server_probe_refresh(
    binary: &std::path::Path,
    refresh_targets: &[String],
) -> Result<()> {
    let mut command = Command::new(binary);
    command.arg("app-server-probe").arg("--force").arg("--json");
    command.args(refresh_targets.iter());
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = spawn_and_reap(command)?;
    Ok(())
}

fn spawn_and_reap(mut command: Command) -> Result<u32> {
    let mut child = command.spawn()?;
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

fn probe_is_fresh_for_selector(probe: &AppServerProbeRecord) -> bool {
    let Ok(fetched_at) = DateTime::parse_from_rfc3339(&probe.fetched_at) else {
        return false;
    };
    let max_age_secs = if probe.error.is_some() {
        APP_SERVER_ERROR_PROBE_MAX_AGE_SECS
    } else {
        APP_SERVER_PROBE_MAX_AGE_SECS
    };
    let age = Utc::now()
        .signed_duration_since(fetched_at.with_timezone(&Utc))
        .num_seconds()
        .max(0) as u64;
    age <= max_age_secs
}

fn app_server_quota_usage_from_probe(probe: &AppServerProbeRecord) -> AppServerQuotaUsage {
    let Some(rate_limits) = best_app_server_rate_limits(probe) else {
        return AppServerQuotaUsage::default();
    };
    let primary_remaining = rate_limits
        .primary
        .as_ref()
        .and_then(|window| window.remaining_percent);
    let weekly_remaining = rate_limits
        .secondary
        .as_ref()
        .and_then(|window| window.remaining_percent);
    let plan_type = normalize_plan_type(rate_limits.plan_type.as_deref().unwrap_or_default());
    let health = if plan_type == "free" {
        Some(Health::Limited)
    } else if primary_remaining.unwrap_or(-1) > 0 && weekly_remaining.unwrap_or(1) > 0 {
        Some(Health::Healthy)
    } else if primary_remaining.is_some() || weekly_remaining.is_some() {
        Some(Health::Limited)
    } else {
        None
    };
    AppServerQuotaUsage {
        is_free_plan: plan_type == "free",
        health,
        primary_remaining,
        weekly_remaining,
    }
}

fn best_app_server_rate_limits(
    probe: &AppServerProbeRecord,
) -> Option<&AppServerRateLimitSnapshot> {
    let direct = probe.rate_limits.as_ref();
    let best_from_map = probe
        .rate_limits_by_limit_id
        .values()
        .max_by(|left, right| {
            app_server_rate_limits_rank(left).cmp(&app_server_rate_limits_rank(right))
        });
    match (direct, best_from_map) {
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

fn app_server_rate_limits_rank(rate_limits: &AppServerRateLimitSnapshot) -> (i32, i32, i64, i64) {
    let plan_rank =
        match normalize_plan_type(rate_limits.plan_type.as_deref().unwrap_or_default()).as_str() {
            "business" => 5,
            "team" => 4,
            "plus" => 3,
            "pro" => 2,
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
        .unwrap_or(-1);
    let primary_remaining = rate_limits
        .primary
        .as_ref()
        .and_then(|window| window.remaining_percent)
        .unwrap_or(-1);
    (
        plan_rank,
        has_secondary,
        secondary_remaining,
        primary_remaining,
    )
}

#[allow(clippy::if_same_then_else)]
fn normalize_plan_type(value: &str) -> String {
    let raw = value.trim().to_ascii_lowercase();
    if raw.contains("business") {
        "business".to_string()
    } else if raw.contains("team") {
        "team".to_string()
    } else if raw == "pro"
        || raw.contains(" pro")
        || raw.starts_with("pro-")
        || raw.ends_with("-pro")
    {
        "plus".to_string()
    } else if raw.contains("plus") {
        "plus".to_string()
    } else if raw.contains("free") {
        "free".to_string()
    } else {
        raw
    }
}

fn has_headroom(window: Option<&crate::v2::cliproxy::QuotaWindow>) -> bool {
    window.map(|w| w.remaining_percent > 0).unwrap_or(true)
}

/// A cliproxy `UsageAccount` row is only a trustworthy "this account is
/// free" signal when the overall snapshot was refreshed recently.
/// Outside that window, an account could have upgraded its plan since
/// the last refresh and we must not silently drop it from candidates.
fn snapshot_row_is_fresh_for_free_signal(
    row: Option<&UsageAccount>,
    snapshot: &UsageSnapshot,
) -> bool {
    if row.is_none() {
        return false;
    }
    let Ok(snapshot_at) = DateTime::parse_from_rfc3339(&snapshot.snapshot_at) else {
        return false;
    };
    let age_secs = Utc::now()
        .signed_duration_since(snapshot_at.with_timezone(&Utc))
        .num_seconds();
    (0..=SNAPSHOT_FREE_PLAN_MAX_AGE_SECS).contains(&age_secs)
}

/// The persisted `AccountMetadata.lane_key` is only a trustworthy "this
/// account is free" signal when we've confirmed the lane recently; an
/// old `lane_last_confirmed_at` may predate a plan upgrade.
fn metadata_free_signal_is_fresh(metadata: &super::accounts::AccountMetadata) -> bool {
    let confirmed_at = metadata.lane_last_confirmed_at.trim();
    if confirmed_at.is_empty() {
        return false;
    }
    let Ok(stamp) = DateTime::parse_from_rfc3339(confirmed_at) else {
        return false;
    };
    let age_secs = Utc::now()
        .signed_duration_since(stamp.with_timezone(&Utc))
        .num_seconds();
    (0..=METADATA_FREE_PLAN_MAX_AGE_SECS).contains(&age_secs)
}

fn load_rr_state(env: &Env) -> RoundRobinState {
    fs::read_to_string(&env.round_robin_state_file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_rr_state(env: &Env, state: &RoundRobinState) -> Result<()> {
    ensure_parent(&env.round_robin_state_file)?;
    let payload = serde_json::to_string_pretty(state)?;
    crate::atomic_write::atomic_write_bytes(&env.round_robin_state_file, payload.as_bytes())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::thread;
    use std::time::Duration;
    use std::time::Instant;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::v2::accounts::{Account, AccountMetadata};
    use crate::v2::cliproxy::{Quota, QuotaWindow};

    fn test_env(name: &str) -> Env {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdx-v2-selector-{name}-{nonce}"));
        Env {
            base_home: base.clone(),
            accounts_root: base.join(".codex-accounts"),
            shared_codex_dir: base.join(".codex"),
            shared_auth_file: base.join(".codex/auth.json"),
            session_index_file: base.join(".codex/session_index.jsonl"),
            session_pins_file: base.join(".codex/cache/cdx-v2-session-pins.json"),
            activity_state_file: base.join(".codex/cache/cdx-v2-activity.json"),
            process_state_file: base.join(".codex/cache/cdx-v2-processes.json"),
            state_sqlite_file: base.join(".codex/state_5.sqlite"),
            cliproxy_state_dir: base.join("cli-proxy-plus"),
            cliproxy_usage_snapshot: base.join("cli-proxy-plus/logs/codex-usage.latest.json"),
            round_robin_state_file: base.join(".codex/cache/cdx-v2-round-robin.json"),
        }
    }

    fn account(key: &str) -> Account {
        Account {
            key: key.to_string(),
            root: PathBuf::from(format!("/tmp/{key}")),
            auth_file: PathBuf::from(format!("/tmp/{key}/auth.json")),
            metadata: AccountMetadata {
                label: key.to_string(),
                auth_source: "fresh_login".to_string(),
                ..AccountMetadata::default()
            },
        }
    }

    fn imported_account(key: &str) -> Account {
        let mut account = account(key);
        account.metadata.auth_source = "cliproxy_import".to_string();
        account.metadata.imported_from = "legacy".to_string();
        account
    }

    fn usage_account(key: &str, primary: i64, weekly: i64, total_tokens: i64) -> UsageAccount {
        UsageAccount {
            source_account: key.to_string(),
            total_tokens,
            quota: Quota {
                allowed: true,
                limit_reached: false,
                primary_window: Some(QuotaWindow {
                    remaining_percent: primary,
                    used_percent: (100 - primary).max(0),
                }),
                secondary_window: Some(QuotaWindow {
                    remaining_percent: weekly,
                    used_percent: (100 - weekly).max(0),
                }),
                ..Quota::default()
            },
            ..UsageAccount::default()
        }
    }

    #[test]
    fn probe_refresh_spawns_without_blocking_selector() {
        let env = test_env("async-probe-refresh");
        let bin_dir = env.base_home.join("bin");
        fs::create_dir_all(&bin_dir).expect("bin dir");
        let marker = env.base_home.join("probe-refresh-marker");
        let script = bin_dir.join("codex-account-fake");
        fs::write(
            &script,
            format!(
                "#!/usr/bin/env bash\nsleep 2\nprintf refreshed > {}\n",
                marker.display()
            ),
        )
        .expect("write fake binary");
        let mut perms = fs::metadata(&script).expect("script meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).expect("chmod fake binary");

        let started = Instant::now();
        spawn_app_server_probe_refresh(&script, &["demo".to_string()]).expect("spawn");
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "refresh should not block selector"
        );

        thread::sleep(Duration::from_millis(2300));
        assert!(
            marker.exists(),
            "background probe refresh should eventually run"
        );
    }

    #[test]
    fn prefers_less_loaded_account_when_headroom_is_similar() {
        let env = test_env("prefers-less-loaded");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                UsageAccount {
                    source_account: "a".to_string(),
                    total_tokens: 100,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 68,
                            used_percent: 32,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 82,
                            used_percent: 18,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
                UsageAccount {
                    source_account: "b".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 80,
                            used_percent: 20,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 90,
                            used_percent: 10,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
            ],
        };
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        let selected = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");
        assert_eq!(selected.account.key, "b");
    }

    #[test]
    fn still_prefers_strongly_healthier_account() {
        let env = test_env("prefers-clearly-healthier");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                UsageAccount {
                    source_account: "a".to_string(),
                    total_tokens: 5,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 35,
                            used_percent: 65,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 40,
                            used_percent: 60,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
                UsageAccount {
                    source_account: "b".to_string(),
                    total_tokens: 200,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 80,
                            used_percent: 20,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 90,
                            used_percent: 10,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
            ],
        };
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        let selected = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");
        assert_eq!(selected.account.key, "b");
    }

    #[test]
    fn falls_back_to_unknown_least_used_when_no_healthy_accounts_exist() {
        let env = test_env("fallback-least-used");
        let candidates = vec![
            Candidate {
                account: account("a"),
                usage: None,
                process_usage: ProcessUsage::default(),
                session_usage: SessionUsage::default(),
                app_server_usage: AppServerUsage::default(),
                activity_usage: ActivityUsage::default(),
                health: Health::Unknown,
                primary_remaining: -1,
                weekly_remaining: -1,
                total_tokens: 50,
            },
            Candidate {
                account: account("b"),
                usage: None,
                process_usage: ProcessUsage::default(),
                session_usage: SessionUsage::default(),
                app_server_usage: AppServerUsage::default(),
                activity_usage: ActivityUsage::default(),
                health: Health::Unknown,
                primary_remaining: -1,
                weekly_remaining: -1,
                total_tokens: 5,
            },
        ];
        let selected = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");
        assert_eq!(selected.account.key, "b");
    }

    #[test]
    fn avoids_hot_account_when_quota_is_similar() {
        let env = test_env("avoids-hot-account");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                UsageAccount {
                    source_account: "a".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 78,
                            used_percent: 22,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 88,
                            used_percent: 12,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
                UsageAccount {
                    source_account: "b".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 80,
                            used_percent: 20,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 90,
                            used_percent: 10,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
            ],
        };
        let mut app_usage = BTreeMap::new();
        app_usage.insert(
            "b".to_string(),
            AppServerUsage {
                live_sockets: 2,
                listeners: 1,
                managed_instances: 3,
                managed_tokens: 250,
            },
        );

        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b")],
            &snapshot,
            &BTreeMap::new(),
            &app_usage,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        let selected = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");
        assert_eq!(selected.account.key, "a");
    }

    #[test]
    fn rotates_across_best_frontier_when_runtime_scores_differ() {
        let env = test_env("rotation-frontier");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                UsageAccount {
                    source_account: "a".to_string(),
                    total_tokens: 0,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 100,
                            used_percent: 0,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 100,
                            used_percent: 0,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
                UsageAccount {
                    source_account: "b".to_string(),
                    total_tokens: 1,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 100,
                            used_percent: 0,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 100,
                            used_percent: 0,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
            ],
        };
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        let first = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");
        let second = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");

        assert_eq!(first.account.key, "a");
        assert_eq!(second.account.key, "b");
    }

    #[test]
    fn cdx_rotates_within_safe_frontier_when_strict_pool_is_tiny() {
        let env = test_env("safe-frontier");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                usage_account("a", 100, 100, 0),
                usage_account("b", 99, 99, 0),
                usage_account("c", 98, 98, 0),
                usage_account("d", 97, 97, 0),
                usage_account("e", 96, 79, 0),
                usage_account("f", 95, 78, 0),
                usage_account("g", 94, 77, 0),
                usage_account("h", 93, 76, 0),
                usage_account("i", 92, 75, 0),
                usage_account("j", 91, 74, 0),
            ],
        };
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![
                account("a"),
                account("b"),
                account("c"),
                account("d"),
                account("e"),
                account("f"),
                account("g"),
                account("h"),
                account("i"),
                account("j"),
            ],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..8 {
            let selected = select_account(&env, &candidates)
                .expect("select")
                .expect("candidate");
            seen.insert(selected.account.key);
        }

        assert_eq!(
            seen,
            std::collections::BTreeSet::from([
                "a".to_string(),
                "b".to_string(),
                "c".to_string(),
                "d".to_string(),
                "e".to_string(),
                "f".to_string(),
                "g".to_string(),
                "h".to_string(),
            ])
        );
    }

    #[test]
    fn cdx_prefers_native_fresh_login_pool_over_imported_accounts() {
        let env = test_env("prefers-fresh-login-pool");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                usage_account("fresh-a", 100, 100, 0),
                usage_account("fresh-b", 99, 99, 0),
                usage_account("fresh-c", 98, 98, 0),
                usage_account("imported", 100, 100, 0),
            ],
        };
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![
                account("fresh-a"),
                account("fresh-b"),
                account("fresh-c"),
                imported_account("imported"),
            ],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..3 {
            let selected = select_account(&env, &candidates)
                .expect("select")
                .expect("candidate");
            seen.insert(selected.account.key);
        }

        assert!(!seen.contains("imported"));
        assert_eq!(seen.len(), 3);
    }

    #[test]
    fn cdx_rotation_bucket_stays_stable_when_headroom_shifts() {
        let env = test_env("stable-cdx-rotation-bucket");
        let snapshot_first = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                usage_account("a", 100, 100, 0),
                usage_account("b", 99, 99, 0),
                usage_account("c", 98, 98, 0),
            ],
        };
        let snapshot_second = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                usage_account("a", 96, 97, 0),
                usage_account("b", 95, 96, 0),
                usage_account("c", 94, 95, 0),
            ],
        };

        let candidates_first = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b"), account("c")],
            &snapshot_first,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        let candidates_second = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b"), account("c")],
            &snapshot_second,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        let first = select_account(&env, &candidates_first)
            .expect("select")
            .expect("candidate");
        let second = select_account(&env, &candidates_second)
            .expect("select")
            .expect("candidate");

        assert_eq!(first.account.key, "a");
        assert_eq!(second.account.key, "b");
    }

    #[test]
    fn runtime_weights_sum_to_one_hundred_percent() {
        assert_eq!(
            PROCESS_WEIGHT_PERCENT
                + SESSION_WEIGHT_PERCENT
                + ACTIVITY_WEIGHT_PERCENT
                + APP_SERVER_WEIGHT_PERCENT
                + TOTAL_TOKENS_WEIGHT_PERCENT
                + MANAGED_TOKENS_WEIGHT_PERCENT,
            100
        );
    }

    #[test]
    fn app_server_weight_is_explicit_fifty_percent() {
        assert_eq!(APP_SERVER_WEIGHT_PERCENT, 50);
    }

    #[test]
    fn selector_probe_freshness_accepts_recent_probe() {
        let probe = AppServerProbeRecord {
            fetched_at: chrono::Utc::now().to_rfc3339(),
            ..AppServerProbeRecord::default()
        };
        assert!(probe_is_fresh_for_selector(&probe));
    }

    #[test]
    fn selector_probe_freshness_rejects_old_probe() {
        let probe = AppServerProbeRecord {
            fetched_at: (chrono::Utc::now()
                - chrono::Duration::seconds((APP_SERVER_PROBE_MAX_AGE_SECS + 5) as i64))
            .to_rfc3339(),
            ..AppServerProbeRecord::default()
        };
        assert!(!probe_is_fresh_for_selector(&probe));
    }

    #[test]
    fn selector_probe_freshness_expires_error_probe_faster() {
        let probe = AppServerProbeRecord {
            fetched_at: (chrono::Utc::now()
                - chrono::Duration::seconds((APP_SERVER_ERROR_PROBE_MAX_AGE_SECS + 1) as i64))
            .to_rfc3339(),
            error: Some("boom".to_string()),
            ..AppServerProbeRecord::default()
        };
        assert!(!probe_is_fresh_for_selector(&probe));
    }

    #[test]
    fn uses_metadata_source_account_when_account_key_differs() {
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![UsageAccount {
                source_account: "root-account".to_string(),
                total_tokens: 1,
                quota: Quota {
                    allowed: true,
                    limit_reached: false,
                    primary_window: Some(QuotaWindow {
                        remaining_percent: 51,
                        used_percent: 49,
                    }),
                    secondary_window: Some(QuotaWindow {
                        remaining_percent: 94,
                        used_percent: 6,
                    }),
                    ..Quota::default()
                },
                ..UsageAccount::default()
            }],
        };
        let account = Account {
            key: "root-account--team".to_string(),
            root: PathBuf::from("/tmp/root-account--team"),
            auth_file: PathBuf::from("/tmp/root-account--team/auth.json"),
            metadata: AccountMetadata {
                label: "team".to_string(),
                source_account: "root-account".to_string(),
                ..AccountMetadata::default()
            },
        };

        let candidates = build_candidates_with_runtime_usage(
            &test_env("metadata-source"),
            vec![account],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        assert_eq!(candidates[0].health, Health::Healthy);
        assert_eq!(candidates[0].primary_remaining, 51);
    }

    #[test]
    fn marks_zero_remaining_window_as_limited() {
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![UsageAccount {
                source_account: "a".to_string(),
                total_tokens: 0,
                quota: Quota {
                    allowed: true,
                    limit_reached: false,
                    primary_window: Some(QuotaWindow {
                        remaining_percent: 0,
                        used_percent: 100,
                    }),
                    secondary_window: Some(QuotaWindow {
                        remaining_percent: 3,
                        used_percent: 97,
                    }),
                    ..Quota::default()
                },
                ..UsageAccount::default()
            }],
        };

        let candidates = build_candidates_with_runtime_usage(
            &test_env("zero-limited"),
            vec![account("a")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        assert_eq!(candidates[0].health, Health::Limited);
    }

    #[test]
    fn app_server_quota_can_make_native_account_healthy_without_snapshot_usage() {
        let env = test_env("app-server-quota-fallback");
        let mut app_quota = BTreeMap::new();
        app_quota.insert(
            "native".to_string(),
            AppServerQuotaUsage {
                is_free_plan: false,
                health: Some(Health::Healthy),
                primary_remaining: Some(100),
                weekly_remaining: Some(42),
            },
        );

        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("native")],
            &UsageSnapshot::default(),
            &app_quota,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        assert_eq!(candidates[0].health, Health::Healthy);
        assert_eq!(candidates[0].primary_remaining, 100);
        assert_eq!(candidates[0].weekly_remaining, 42);
    }

    #[test]
    fn excludes_free_accounts_from_snapshot_candidates() {
        let snapshot = UsageSnapshot {
            snapshot_at: Utc::now().to_rfc3339(),
            accounts: vec![UsageAccount {
                source_account: "free".to_string(),
                total_tokens: 0,
                quota: Quota {
                    allowed: true,
                    limit_reached: false,
                    plan_type: "free".to_string(),
                    primary_window: Some(QuotaWindow {
                        remaining_percent: 100,
                        used_percent: 0,
                    }),
                    ..Quota::default()
                },
                ..UsageAccount::default()
            }],
        };

        let candidates = build_candidates_with_runtime_usage(
            &test_env("exclude-free-snapshot"),
            vec![account("free")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        assert!(candidates.is_empty());
    }

    #[test]
    fn stale_snapshot_free_signal_does_not_exclude_candidate() {
        // A snapshot_at stamp from a week ago is too old to be trusted
        // as a live free-plan signal; the account may have upgraded
        // since. The candidate must survive rather than being silently
        // dropped.
        let stale = Utc::now() - chrono::Duration::days(7);
        let snapshot = UsageSnapshot {
            snapshot_at: stale.to_rfc3339(),
            accounts: vec![UsageAccount {
                source_account: "upgraded".to_string(),
                total_tokens: 0,
                quota: Quota {
                    allowed: true,
                    limit_reached: false,
                    plan_type: "free".to_string(),
                    primary_window: Some(QuotaWindow {
                        remaining_percent: 100,
                        used_percent: 0,
                    }),
                    ..Quota::default()
                },
                ..UsageAccount::default()
            }],
        };

        let candidates = build_candidates_with_runtime_usage(
            &test_env("stale-free-signal"),
            vec![account("upgraded")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        assert_eq!(candidates.len(), 1);
    }

    #[test]
    fn excludes_live_free_accounts_even_when_snapshot_looks_paid() {
        let env = test_env("exclude-free-app-server");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![UsageAccount {
                source_account: "free-now".to_string(),
                total_tokens: 0,
                quota: Quota {
                    allowed: true,
                    limit_reached: false,
                    plan_type: "plus".to_string(),
                    primary_window: Some(QuotaWindow {
                        remaining_percent: 91,
                        used_percent: 9,
                    }),
                    secondary_window: Some(QuotaWindow {
                        remaining_percent: 88,
                        used_percent: 12,
                    }),
                    ..Quota::default()
                },
                ..UsageAccount::default()
            }],
        };
        let mut app_quota = BTreeMap::new();
        app_quota.insert(
            "free-now".to_string(),
            AppServerQuotaUsage {
                is_free_plan: true,
                health: Some(Health::Limited),
                primary_remaining: Some(100),
                weekly_remaining: None,
            },
        );

        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("free-now")],
            &snapshot,
            &app_quota,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        assert!(candidates.is_empty());
    }

    #[test]
    fn avoids_recently_touched_account_when_quota_is_similar() {
        let env = test_env("avoids-recently-touched");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                UsageAccount {
                    source_account: "a".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 78,
                            used_percent: 22,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 88,
                            used_percent: 12,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
                UsageAccount {
                    source_account: "b".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 80,
                            used_percent: 20,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 90,
                            used_percent: 10,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
            ],
        };
        let mut activity = BTreeMap::new();
        activity.insert(
            "b".to_string(),
            ActivityUsage {
                hot_events: 2,
                warm_events: 2,
                latest_seen_at: chrono::Utc::now().timestamp(),
            },
        );

        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &activity,
        );
        let selected = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");
        assert_eq!(selected.account.key, "a");
    }

    #[test]
    fn avoids_account_with_more_live_sessions_when_quota_is_similar() {
        let env = test_env("avoids-live-session-account");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                UsageAccount {
                    source_account: "a".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 78,
                            used_percent: 22,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 88,
                            used_percent: 12,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
                UsageAccount {
                    source_account: "b".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 80,
                            used_percent: 20,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 90,
                            used_percent: 10,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
            ],
        };
        let mut session_usage = BTreeMap::new();
        session_usage.insert(
            "b".to_string(),
            SessionUsage {
                pinned_sessions: 2,
                hot_sessions: 1,
                warm_sessions: 2,
                latest_seen_at: chrono::Utc::now().timestamp(),
            },
        );

        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &session_usage,
            &BTreeMap::new(),
        );
        let selected = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");
        assert_eq!(selected.account.key, "a");
    }

    #[test]
    fn avoids_account_with_live_codex_process_when_quota_is_similar() {
        let env = test_env("avoids-live-process-account");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                UsageAccount {
                    source_account: "a".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 78,
                            used_percent: 22,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 88,
                            used_percent: 12,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
                UsageAccount {
                    source_account: "b".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 80,
                            used_percent: 20,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 90,
                            used_percent: 10,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
            ],
        };
        let mut process_usage = BTreeMap::new();
        process_usage.insert(
            "b".to_string(),
            ProcessUsage {
                live_processes: 1,
                latest_seen_at: chrono::Utc::now().timestamp(),
            },
        );

        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &process_usage,
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        let selected = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");
        assert_eq!(selected.account.key, "a");
    }

    #[test]
    fn resume_selector_avoids_recently_touched_frontier_account() {
        let env = test_env("resume-avoids-touched");
        fs::create_dir_all(&env.accounts_root).expect("accounts root");
        fs::write(env.accounts_root.join(".touched_account"), "b\n").expect("touched marker");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                UsageAccount {
                    source_account: "a".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 79,
                            used_percent: 21,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 89,
                            used_percent: 11,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
                UsageAccount {
                    source_account: "b".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 80,
                            used_percent: 20,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 90,
                            used_percent: 10,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
            ],
        };

        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        let selected = select_account_for_resume(&env, &candidates)
            .expect("select")
            .expect("candidate");
        assert_eq!(selected.account.key, "a");
    }

    #[test]
    fn resume_selector_keeps_recently_touched_account_when_it_is_only_frontier_choice() {
        let env = test_env("resume-keeps-only-choice");
        fs::create_dir_all(&env.accounts_root).expect("accounts root");
        fs::write(env.accounts_root.join(".touched_account"), "b\n").expect("touched marker");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                UsageAccount {
                    source_account: "a".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 40,
                            used_percent: 60,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 40,
                            used_percent: 60,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
                UsageAccount {
                    source_account: "b".to_string(),
                    total_tokens: 10,
                    quota: Quota {
                        allowed: true,
                        limit_reached: false,
                        primary_window: Some(QuotaWindow {
                            remaining_percent: 80,
                            used_percent: 20,
                        }),
                        secondary_window: Some(QuotaWindow {
                            remaining_percent: 90,
                            used_percent: 10,
                        }),
                        ..Quota::default()
                    },
                    ..UsageAccount::default()
                },
            ],
        };

        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        let selected = select_account_for_resume(&env, &candidates)
            .expect("select")
            .expect("candidate");
        assert_eq!(selected.account.key, "b");
    }

    #[test]
    fn cdxr_resume_rotates_within_safe_frontier_instead_of_broad_rotation() {
        let env = test_env("resume-safe-frontier");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                usage_account("a", 100, 100, 0),
                usage_account("b", 99, 99, 0),
                usage_account("c", 98, 98, 0),
                usage_account("d", 97, 97, 0),
                usage_account("e", 96, 79, 0),
                usage_account("f", 95, 78, 0),
                usage_account("g", 94, 77, 0),
                usage_account("h", 93, 76, 0),
                usage_account("i", 92, 75, 0),
                usage_account("j", 91, 74, 0),
            ],
        };
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![
                account("a"),
                account("b"),
                account("c"),
                account("d"),
                account("e"),
                account("f"),
                account("g"),
                account("h"),
                account("i"),
                account("j"),
            ],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..8 {
            let selected = select_account_for_resume(&env, &candidates)
                .expect("select")
                .expect("candidate");
            seen.insert(selected.account.key);
        }

        assert_eq!(
            seen,
            std::collections::BTreeSet::from([
                "a".to_string(),
                "b".to_string(),
                "c".to_string(),
                "d".to_string(),
                "e".to_string(),
                "f".to_string(),
                "g".to_string(),
                "h".to_string(),
            ])
        );
    }

    #[test]
    fn fresh_selector_prefers_healthier_native_account_over_weak_frontier_member() {
        let env = test_env("fresh-prefers-healthier-native");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                usage_account("a", 11, 11, 0),
                usage_account("b", 100, 100, 0),
                usage_account("c", 99, 98, 0),
            ],
        };
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b"), account("c")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        let seen = (0..4)
            .map(|_| {
                select_account(&env, &candidates)
                    .expect("select")
                    .expect("candidate")
                    .account
                    .key
            })
            .collect::<std::collections::BTreeSet<_>>();

        assert_eq!(
            seen,
            std::collections::BTreeSet::from(["b".to_string(), "c".to_string()])
        );
    }

    #[test]
    fn fresh_selector_avoids_recently_selected_account_when_idle_alternative_exists() {
        let env = test_env("fresh-avoids-recent-selection");
        let cache_dir = env.shared_codex_dir.join("cache");
        fs::create_dir_all(&cache_dir).expect("create cache dir");
        fs::write(
            cache_dir.join("cdx-routing-memory.json"),
            serde_json::json!({
                "accounts": {
                    "a": {
                        "trust_score_milli": 0,
                        "last_selected_at": chrono::Utc::now().to_rfc3339()
                    },
                    "b": {
                        "trust_score_milli": 0
                    }
                }
            })
            .to_string(),
        )
        .expect("write routing memory");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                usage_account("a", 100, 100, 0),
                usage_account("b", 100, 100, 0),
            ],
        };
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        let selected = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");

        assert_eq!(selected.account.key, "b");
    }

    #[test]
    fn fresh_selector_does_not_rotate_into_busy_account_within_safe_frontier() {
        let env = test_env("fresh-avoids-busy-frontier");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                usage_account("a", 100, 100, 0),
                usage_account("b", 99, 99, 0),
                usage_account("c", 98, 98, 0),
            ],
        };
        let mut process_usage = BTreeMap::new();
        process_usage.insert(
            "a".to_string(),
            ProcessUsage {
                live_processes: 1,
                latest_seen_at: chrono::Utc::now().timestamp(),
            },
        );
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b"), account("c")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &process_usage,
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        let seen = (0..4)
            .map(|_| {
                select_account(&env, &candidates)
                    .expect("select")
                    .expect("candidate")
                    .account
                    .key
            })
            .collect::<std::collections::BTreeSet<_>>();

        assert_eq!(
            seen,
            std::collections::BTreeSet::from(["b".to_string(), "c".to_string()])
        );
    }

    #[test]
    fn fresh_selector_uses_wider_safe_frontier_than_three_accounts() {
        let env = test_env("fresh-wider-frontier");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                usage_account("a", 100, 100, 0),
                usage_account("b", 100, 100, 0),
                usage_account("c", 100, 100, 0),
                usage_account("d", 100, 100, 0),
                usage_account("e", 100, 100, 0),
                usage_account("f", 100, 100, 0),
            ],
        };
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![
                account("a"),
                account("b"),
                account("c"),
                account("d"),
                account("e"),
                account("f"),
            ],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        let seen = (0..6)
            .map(|_| {
                select_account(&env, &candidates)
                    .expect("select")
                    .expect("candidate")
                    .account
                    .key
            })
            .collect::<std::collections::BTreeSet<_>>();

        assert!(seen.len() >= 4, "expected wider frontier, got {seen:?}");
    }

    #[test]
    fn stale_learned_score_decays_and_does_not_dominate_fresher_account() {
        let env = test_env("stale-learned-score-decays");
        let cache_dir = env.shared_codex_dir.join("cache");
        fs::create_dir_all(&cache_dir).expect("create cache dir");
        fs::write(
            cache_dir.join("cdx-routing-memory.json"),
            serde_json::json!({
                "accounts": {
                    "a": {
                        "trust_score_milli": 900,
                        "last_success_at": (chrono::Utc::now() - chrono::Duration::days(45)).to_rfc3339()
                    },
                    "b": {
                        "trust_score_milli": 120,
                        "last_success_at": chrono::Utc::now().to_rfc3339()
                    }
                }
            })
            .to_string(),
        )
        .expect("write routing memory");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                usage_account("a", 100, 100, 0),
                usage_account("b", 100, 100, 0),
            ],
        };
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        let selected = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");

        assert_eq!(selected.account.key, "b");
    }

    #[test]
    fn avoids_low_weekly_account_when_headroom_is_otherwise_similar() {
        let env = test_env("avoids-low-weekly-account");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                usage_account("a", 100, 14, 0),
                usage_account("b", 100, 83, 0),
            ],
        };
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        let selected = select_account(&env, &candidates)
            .expect("select")
            .expect("candidate");

        assert_eq!(selected.account.key, "b");
    }

    #[test]
    fn safe_frontier_limit_scales_with_pool_size() {
        assert_eq!(effective_safe_frontier_limit(0, SAFE_FRONTIER_MAX_LIMIT), 1);
        assert_eq!(effective_safe_frontier_limit(2, SAFE_FRONTIER_MAX_LIMIT), 2);
        assert_eq!(effective_safe_frontier_limit(4, SAFE_FRONTIER_MAX_LIMIT), 4);
        assert_eq!(
            effective_safe_frontier_limit(10, SAFE_FRONTIER_MAX_LIMIT),
            8
        );
        assert_eq!(
            effective_safe_frontier_limit(30, SAFE_FRONTIER_MAX_LIMIT),
            8
        );
    }

    #[test]
    fn routing_memory_records_launch_and_exit_for_v2_selector() {
        let env = test_env("routing-memory-updates");

        record_routing_launch(&env, "demo").expect("record launch");
        let after_launch = load_routing_memory(&env);
        let entry = after_launch.accounts.get("demo").expect("launch entry");
        assert_eq!(entry.launch_count, 1);
        assert!(!entry.last_selected_at.is_empty());

        record_routing_exit_code(&env, "demo", Some(0)).expect("record success");
        let after_success = load_routing_memory(&env);
        let entry = after_success.accounts.get("demo").expect("success entry");
        assert_eq!(entry.success_count, 1);
        assert_eq!(entry.failure_count, 0);
        assert_eq!(entry.trust_score_milli, 120);
        assert!(!entry.last_success_at.is_empty());

        record_routing_exit_code(&env, "demo", Some(1)).expect("record failure");
        let after_failure = load_routing_memory(&env);
        let entry = after_failure.accounts.get("demo").expect("failure entry");
        assert_eq!(entry.success_count, 1);
        assert_eq!(entry.failure_count, 1);
        // Exit code 1 is a mild user-quit / known non-routing failure:
        // we cap its penalty so a single quit can't wipe out a successful
        // launch. 120 (success) + -45 (mild) = 75.
        assert_eq!(entry.trust_score_milli, 75);
        assert!(!entry.last_failure_at.is_empty());

        record_routing_exit_code(&env, "demo", Some(137)).expect("record hard failure");
        let after_hard = load_routing_memory(&env);
        let entry = after_hard.accounts.get("demo").expect("hard failure entry");
        assert_eq!(entry.failure_count, 2);
        // SIGKILL (137) is a real problem signal: larger penalty.
        assert_eq!(entry.trust_score_milli, 75 - 120);
    }

    #[test]
    #[cfg(unix)]
    fn detached_helper_process_is_reaped_instead_of_becoming_zombie() {
        let mut command = Command::new("sh");
        command.arg("-c").arg("exit 0");

        let pid = spawn_and_reap(command).expect("spawn helper");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match child_process_state(pid) {
                None => break,
                Some(state) if state.starts_with('Z') => {
                    panic!("expected helper process {pid} to be reaped, found zombie state {state}")
                }
                Some(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Some(state) => panic!("expected helper process {pid} to exit, found state {state}"),
            }
        }
    }

    #[cfg(unix)]
    fn child_process_state(pid: u32) -> Option<String> {
        let output = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .expect("run ps");
        if !output.status.success() {
            return None;
        }
        let state = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if state.is_empty() { None } else { Some(state) }
    }

    #[test]
    fn resume_selector_prefers_healthier_native_account_over_weak_frontier_member() {
        let env = test_env("resume-prefers-healthier-native");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                usage_account("a", 11, 11, 0),
                usage_account("b", 100, 100, 0),
                usage_account("c", 99, 98, 0),
            ],
        };
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b"), account("c")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        let selected = select_account_for_resume(&env, &candidates)
            .expect("select")
            .expect("candidate");

        assert_eq!(selected.account.key, "b");
    }

    #[test]
    fn resume_selector_prefers_higher_learned_score_when_headroom_is_similar() {
        let env = test_env("resume-prefers-learned-score");
        let cache_dir = env.shared_codex_dir.join("cache");
        fs::create_dir_all(&cache_dir).expect("create cache dir");
        fs::write(
            cache_dir.join("cdx-routing-memory.json"),
            serde_json::json!({
                "accounts": {
                    "a": { "trust_score_milli": 50 },
                    "b": { "trust_score_milli": 420 }
                }
            })
            .to_string(),
        )
        .expect("write routing memory");
        let snapshot = UsageSnapshot {
            snapshot_at: String::new(),
            accounts: vec![
                usage_account("a", 100, 100, 0),
                usage_account("b", 99, 99, 0),
            ],
        };
        let candidates = build_candidates_with_runtime_usage(
            &env,
            vec![account("a"), account("b")],
            &snapshot,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );

        let selected = select_account_for_resume(&env, &candidates)
            .expect("select")
            .expect("candidate");

        assert_eq!(selected.account.key, "b");
    }
}
