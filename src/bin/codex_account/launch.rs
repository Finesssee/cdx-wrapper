use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use regex::Regex;
use serde_json::Value;

use cdx_wrapper::app_server::now_rfc3339;
use cdx_wrapper::runtime_health::{CleanupMode, RuntimeHealthReport};

use super::Env;
use super::accounts::resolve_account;
use super::binaries::codex_session_binary;
use super::commands::run_session_passthrough;
use super::dto::{QuotaPrewarmState, RuntimeCleanupState, SmartResumeCandidate};
use super::env_command::codex_env_command;
use super::lane_coord::mark_account_used;
use super::markers::set_marker;
use super::metadata::{metadata_identity_key, metadata_lane_key, read_metadata};
use super::picker::{
    PickerRow, touch_routing_memory_on_launch, update_routing_memory_for_exit_code,
};
use super::picker_interactive::build_picker_state;
use super::prewarm_state::{
    quota_prewarm_recent, quota_prewarm_state_path, runtime_cleanup_recent,
    runtime_cleanup_state_path,
};
use super::probe::{app_server_quota_summary_from_probe, cached_or_missing_app_server_probe};
use super::quota_cache::{cached_quota_summary, quota_cache_file, quota_cache_is_fresh};
use super::state::{active_account, latest_marker, queue_post_run, runtime_health_report};
use super::tool_paths::quota_tool;
use super::ws_bridge::run_app_server_command;
pub(super) fn emit_runtime_cleanup_notice(
    report: &RuntimeHealthReport,
    quiet: bool,
    json_output: bool,
    to_stderr: bool,
) {
    if quiet || json_output || !report.changed() {
        return;
    }
    let message = format!(
        "WARN  runtime-cleanup: killed {} stale group(s), pruned {} broken helper dir(s)",
        report.stale_groups_killed, report.broken_helper_dirs_pruned
    );
    if to_stderr {
        eprintln!("{message}");
    } else {
        println!("{message}");
    }
}

pub(super) fn run_cleanup(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let quiet = args.iter().any(|arg| arg == "--quiet");
    let json_output = args.iter().any(|arg| arg == "--json");
    if env.root.exists() {
        for entry in fs::read_dir(&env.root)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && entry.file_name().to_string_lossy().starts_with(".pending.")
            {
                fs::remove_dir_all(entry.path())?;
            }
        }
    }
    let runtime = runtime_health_report(env, CleanupMode::Mutate);
    emit_runtime_cleanup_notice(&runtime, quiet, json_output, false);
    run_session_passthrough(env, "cleanup-stale-mcp", args)
}

pub(super) fn run_runtime_cleanup(env: &Env, quiet: bool) -> Result<()> {
    let runtime = runtime_health_report(env, CleanupMode::Mutate);
    emit_runtime_cleanup_notice(&runtime, quiet, false, true);
    Ok(())
}

pub(super) fn run_codex_command(
    env: &Env,
    account: &str,
    explicit_session_id: Option<&str>,
    remember_active: bool,
    args: &[OsString],
) -> Result<ExitCode> {
    let resolved = resolve_account(env, account)?;
    if args
        .first()
        .is_some_and(|arg| arg.to_string_lossy().as_ref() == "app-server")
    {
        return run_app_server_command(env, &resolved, remember_active, args);
    }
    if remember_active {
        set_marker(&env.active_account_file, &resolved)?;
    }
    set_marker(&env.touched_account_file, &resolved)?;
    let _ = touch_routing_memory_on_launch(env, &resolved);
    let _ = maybe_start_runtime_cleanup(env, "launch");
    let _ = run_session_passthrough(env, "canonicalize-rollout-paths", Vec::<OsString>::new())?;
    let _ = run_session_passthrough(
        env,
        "cleanup-stale-mcp",
        vec![
            OsString::from("--quiet"),
            OsString::from("--trigger-source"),
            OsString::from("launch"),
        ],
    )?;
    let before_marker = latest_marker(env)?;
    let status = codex_env_command(env, &resolved)?.args(args).status()?;
    mark_account_used(env, &resolved)?;
    let _ = update_routing_memory_for_exit_code(env, &resolved, status.code());
    queue_post_run(
        env,
        &resolved,
        &before_marker,
        explicit_session_id.unwrap_or_default(),
    )?;
    Ok(super::exit_code(status.code()))
}

pub(super) fn prepare_account_launch(
    env: &Env,
    account: &str,
    remember_active: bool,
) -> Result<()> {
    if remember_active {
        set_marker(&env.active_account_file, account)?;
    }
    set_marker(&env.touched_account_file, account)?;
    let _ = touch_routing_memory_on_launch(env, account);
    let _ = maybe_start_runtime_cleanup(env, "launch");
    let _ = run_session_passthrough(env, "canonicalize-rollout-paths", Vec::<OsString>::new())?;
    let _ = run_session_passthrough(
        env,
        "cleanup-stale-mcp",
        vec![
            OsString::from("--quiet"),
            OsString::from("--trigger-source"),
            OsString::from("launch"),
        ],
    )?;
    Ok(())
}

pub(super) fn finish_account_launch(env: &Env, account: &str) -> Result<()> {
    mark_account_used(env, account)
}

pub(super) fn value_as_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_f64().map(|value| value as i64))
}

pub(super) fn value_as_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_i64().map(|value| value.max(0) as u64))
}

pub(super) fn value_to_compact_string(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_string();
    }
    serde_json::to_string(value).unwrap_or_else(|_| "unknown".to_string())
}

pub(super) fn epoch_seconds_to_rfc3339(value: i64) -> Option<String> {
    chrono::DateTime::<Utc>::from_timestamp(value, 0).map(|time| time.to_rfc3339())
}

pub(super) fn parse_rfc3339_utc(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

pub(super) fn resolve_resume_target_id(env: &Env, target: &str) -> Result<String> {
    let output = Command::new(codex_session_binary(env)?)
        .arg("resolve-target")
        .arg(target)
        .output()?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        Ok(String::new())
    }
}

pub(super) fn is_full_session_id(target: &str) -> bool {
    Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
        .expect("valid full session id regex")
        .is_match(target)
}

pub(super) fn resolve_pinned_resume(env: &Env, target: &str) -> Result<Option<(String, String)>> {
    let output = Command::new(codex_session_binary(env)?)
        .arg("resolve-pinned")
        .arg(target)
        .output()?;
    if !output.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let mut parts = text.splitn(2, '\t');
    let session_id = parts.next().unwrap_or_default().to_string();
    let account = parts.next().unwrap_or_default().to_string();
    if session_id.is_empty() || account.is_empty() {
        Ok(None)
    } else {
        Ok(Some((session_id, account)))
    }
}

pub(super) fn maybe_start_runtime_cleanup(env: &Env, trigger_source: &str) -> Result<bool> {
    let binary = env::current_exe().context("resolve codex-account binary for runtime cleanup")?;
    maybe_start_runtime_cleanup_with_binary(env, &binary, trigger_source)
}

pub(super) fn maybe_start_runtime_cleanup_with_binary(
    env: &Env,
    binary: &Path,
    trigger_source: &str,
) -> Result<bool> {
    let state_path = runtime_cleanup_state_path(env);
    if runtime_cleanup_recent(&state_path) {
        return Ok(false);
    }
    if let Some(parent) = state_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut command = Command::new(binary);
    command
        .arg("runtime-cleanup")
        .arg("--quiet")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let Ok(child) = command.spawn() else {
        return Ok(false);
    };
    let state = RuntimeCleanupState {
        started_at: now_rfc3339(),
        pid: Some(child.id()),
        trigger_source: trigger_source.to_string(),
    };
    cdx_wrapper::atomic_write::atomic_write_bytes(
        &state_path,
        format!("{}\n", serde_json::to_string_pretty(&state)?).as_bytes(),
    )?;
    Ok(true)
}

pub(super) fn maybe_start_quota_prewarm(env: &Env) -> Result<bool> {
    let Some(quota_bin) = quota_tool() else {
        return Ok(false);
    };
    if !quota_bin.exists() {
        return Ok(false);
    }
    let Some(cache_path) = quota_cache_file() else {
        return Ok(false);
    };
    if quota_cache_is_fresh(&cache_path) {
        return Ok(false);
    }

    let state_path = quota_prewarm_state_path(env);
    if quota_prewarm_recent(&state_path) {
        return Ok(false);
    }
    if let Some(parent) = state_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut command = Command::new(&quota_bin);
    command
        .arg("--all")
        .arg("--json")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let Ok(child) = command.spawn() else {
        return Ok(false);
    };
    let state = QuotaPrewarmState {
        started_at: now_rfc3339(),
        pid: Some(child.id()),
    };
    cdx_wrapper::atomic_write::atomic_write_bytes(
        &state_path,
        format!("{}\n", serde_json::to_string_pretty(&state)?).as_bytes(),
    )?;
    Ok(true)
}

pub(super) fn should_use_active_account_for_smart_resume(env: &Env, account: &str) -> Result<bool> {
    let summary = cached_or_missing_app_server_probe(env, account)
        .as_ref()
        .and_then(app_server_quota_summary_from_probe)
        .map(Some)
        .unwrap_or(cached_quota_summary(env, account)?);
    Ok(summary.as_ref().is_some_and(|summary| {
        matches!(summary.state.as_str(), "OK" | "WARN")
            && matches!(
                summary.evidence_level.as_str(),
                "app_server_live" | "live_verified" | "fallback_verified"
            )
    }))
}

pub(super) fn smart_resume_candidate_from_row(row: &PickerRow) -> Option<SmartResumeCandidate> {
    if !row.smart_resume_eligible {
        return None;
    }
    let state_rank = match row.state.as_str() {
        "OK" => 0,
        "WARN" => 1,
        _ => return None,
    };
    Some((
        row.account.clone(),
        state_rank,
        -row.five_remaining.max(-1),
        -row.seven_remaining.max(-1),
        -row.learned_score,
        -row.live_pressure_score,
        if row.favorite { 0 } else { 1 },
        row.acct.to_ascii_lowercase(),
    ))
}

pub(super) fn pick_best_smart_resume_candidate<I>(rows: I) -> Option<String>
where
    I: IntoIterator<Item = SmartResumeCandidate>,
{
    let mut best: Option<SmartResumeCandidate> = None;
    for candidate in rows {
        if best.as_ref().is_none_or(|current| {
            candidate.1 < current.1
                || (
                    candidate.1,
                    candidate.2,
                    candidate.3,
                    candidate.4,
                    candidate.5,
                    candidate.6,
                    &candidate.7,
                ) < (
                    current.1, current.2, current.3, current.4, current.5, current.6, &current.7,
                )
        }) {
            best = Some(candidate);
        }
    }
    best.map(|candidate| candidate.0)
}

pub(super) fn best_sibling_lane_for_smart_resume(
    env: &Env,
    account: &str,
) -> Result<Option<String>> {
    let resolved = resolve_account(env, account)?;
    let meta = read_metadata(&env.metadata_file(&resolved));
    let identity_key = metadata_identity_key(&meta);
    let lane_key = metadata_lane_key(&meta);
    if identity_key.is_empty() {
        return Ok(None);
    }

    let state = build_picker_state(env)?;
    Ok(pick_best_smart_resume_candidate(
        state
            .rows
            .into_iter()
            .filter(|row| row.account != resolved)
            .filter(|row| row.identity_key == identity_key && row.lane_key != lane_key)
            .filter_map(|row| smart_resume_candidate_from_row(&row)),
    ))
}

pub(super) fn best_account_for_smart_resume(env: &Env) -> Result<Option<String>> {
    let state = build_picker_state(env)?;
    Ok(pick_best_smart_resume_candidate(
        state
            .rows
            .into_iter()
            .filter_map(|row| smart_resume_candidate_from_row(&row)),
    ))
}

pub(super) fn normalize_resume_args(
    env: &Env,
    args: &[OsString],
) -> Result<(Option<String>, Vec<OsString>)> {
    if args.is_empty() {
        return Ok((None, Vec::new()));
    }
    let target = args[0].to_string_lossy().to_string();
    if target.starts_with('-') {
        return Ok((None, args.to_vec()));
    }
    let resolved = resolve_resume_target_id(env, &target)?;
    if resolved.is_empty() {
        if is_full_session_id(&target) {
            bail!("unknown session id: {target}");
        }
        return Ok((None, args.to_vec()));
    }
    let mut normalized = vec![OsString::from(resolved.clone())];
    normalized.extend_from_slice(&args[1..]);
    Ok((Some(resolved), normalized))
}

pub(super) fn run_resume(env: &Env, account: &str, args: Vec<OsString>) -> Result<ExitCode> {
    if args.is_empty() {
        return run_codex_command(env, account, None, true, &[OsString::from("resume")]);
    }
    let (explicit_session_id, normalized_args) = normalize_resume_args(env, &args)?;
    let mut command_args = vec![OsString::from("resume")];
    command_args.extend(normalized_args);
    run_codex_command(
        env,
        account,
        explicit_session_id.as_deref(),
        true,
        &command_args,
    )
}

pub(super) fn run_smart_resume(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let _ = maybe_start_quota_prewarm(env);
    if let Some(first) = args.first() {
        let target = first.to_string_lossy().to_string();
        if !target.starts_with('-')
            && let Some((session_id, account)) = resolve_pinned_resume(env, &target)?
        {
            let mut rest = vec![OsString::from(session_id)];
            rest.extend_from_slice(&args[1..]);
            return run_resume(env, &account, rest);
        }
    }
    if let Some(active) = active_account(env)
        && should_use_active_account_for_smart_resume(env, &active)?
    {
        return run_resume(env, &active, args);
    }
    if let Some(active) = active_account(env)
        && let Some(sibling_lane) = best_sibling_lane_for_smart_resume(env, &active)?
    {
        return run_resume(env, &sibling_lane, args);
    }
    if let Some(best) = best_account_for_smart_resume(env)? {
        return run_resume(env, &best, args);
    }
    super::dispatch_runners::run_repick_resume(env, args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn value_as_i64_accepts_int_and_float() {
        assert_eq!(value_as_i64(&json!(7)), Some(7));
        assert_eq!(value_as_i64(&json!(7.9)), Some(7));
        assert_eq!(value_as_i64(&json!(-3.2)), Some(-3));
        assert_eq!(value_as_i64(&json!("7")), None);
        assert_eq!(value_as_i64(&json!(null)), None);
    }

    #[test]
    fn value_as_u64_clamps_negative_to_zero() {
        assert_eq!(value_as_u64(&json!(42u64)), Some(42));
        assert_eq!(value_as_u64(&json!(-5)), Some(0));
        assert_eq!(value_as_u64(&json!("42")), None);
    }

    #[test]
    fn value_to_compact_string_prefers_raw_str() {
        assert_eq!(value_to_compact_string(&json!("hello")), "hello");
        assert_eq!(value_to_compact_string(&json!(42)), "42");
        assert_eq!(value_to_compact_string(&json!({"a": 1})), "{\"a\":1}");
        assert_eq!(value_to_compact_string(&json!(null)), "null");
    }

    #[test]
    fn epoch_seconds_roundtrip_with_parse_rfc3339() {
        let ts = 1_700_000_000;
        let rendered = epoch_seconds_to_rfc3339(ts).expect("valid epoch");
        let parsed = parse_rfc3339_utc(&rendered).expect("round-trip");
        assert_eq!(parsed.timestamp(), ts);
    }

    #[test]
    fn parse_rfc3339_rejects_garbage() {
        assert!(parse_rfc3339_utc("not a date").is_none());
        assert!(parse_rfc3339_utc("").is_none());
    }

    #[test]
    fn is_full_session_id_matches_uuid_shape_only() {
        assert!(is_full_session_id("019d5925-5ee0-72d1-8562-892a8bf7682d"));
        assert!(is_full_session_id("ABCDEF01-1234-5678-9ABC-DEF012345678"));
        assert!(!is_full_session_id("019d5925"));
        assert!(!is_full_session_id("weekly-review"));
        assert!(!is_full_session_id(""));
        assert!(!is_full_session_id(
            "019d5925-5ee0-72d1-8562-892a8bf7682d-extra"
        ));
    }

    fn candidate(
        account: &str,
        state_rank: i32,
        five: i64,
        seven: i64,
        learned: i64,
        live: i64,
        favorite: bool,
    ) -> SmartResumeCandidate {
        (
            account.to_string(),
            state_rank,
            five,
            seven,
            learned,
            live,
            if favorite { 0 } else { 1 },
            account.to_ascii_lowercase(),
        )
    }

    #[test]
    fn pick_best_smart_resume_prefers_lower_state_rank() {
        let rows = vec![
            candidate("bad", 1, 0, 0, 0, 0, false),
            candidate("good", 0, 0, 0, 0, 0, false),
        ];
        assert_eq!(
            pick_best_smart_resume_candidate(rows).as_deref(),
            Some("good")
        );
    }

    #[test]
    fn pick_best_smart_resume_uses_tiebreakers() {
        let rows = vec![
            candidate("a", 0, 0, 0, 0, 0, false),
            candidate("b", 0, -5, 0, 0, 0, false),
            candidate("c", 0, -5, -2, 0, 0, false),
        ];
        assert_eq!(pick_best_smart_resume_candidate(rows).as_deref(), Some("c"));
    }

    #[test]
    fn pick_best_smart_resume_returns_none_on_empty() {
        let rows: Vec<SmartResumeCandidate> = Vec::new();
        assert!(pick_best_smart_resume_candidate(rows).is_none());
    }

    #[test]
    fn pick_best_smart_resume_prefers_favorites_as_final_tiebreak() {
        let rows = vec![
            candidate("alpha", 0, 0, 0, 0, 0, false),
            candidate("bravo", 0, 0, 0, 0, 0, true),
        ];
        assert_eq!(
            pick_best_smart_resume_candidate(rows).as_deref(),
            Some("bravo")
        );
    }
}
