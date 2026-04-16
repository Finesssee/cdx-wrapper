use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use cdx_wrapper::runtime_health::{CleanupMode, RuntimeHealthReport};
use chrono::{DateTime, Local};
use serde_json::Value;

use super::Env;
use super::binaries::{codex_auth_binary, codex_session_binary};
use super::dto::{AuthSummaryPayload, AuthSummaryRow};
use super::markers::read_marker;

pub(super) fn active_account(env: &Env) -> Option<String> {
    read_marker(&env.active_account_file).or_else(|| read_marker(&env.legacy_last_account_file))
}

pub(super) fn touched_account(env: &Env) -> Option<String> {
    read_marker(&env.touched_account_file)
}

pub(super) fn session_summary(env: &Env) -> Result<(usize, String)> {
    if !env.global_sessions_dir.exists() {
        return Ok((0, String::new()));
    }
    let mut count = 0usize;
    let mut latest: Option<std::time::SystemTime> = None;
    visit_jsonl_files(&env.global_sessions_dir, &mut |path| {
        count += 1;
        if let Ok(meta) = path.metadata()
            && let Ok(mtime) = meta.modified()
        {
            latest = latest.map(|current| current.max(mtime)).or(Some(mtime));
        }
        Ok(())
    })?;
    let last = latest
        .map(|time| {
            let dt: DateTime<Local> = DateTime::from(time);
            dt.format("%Y-%m-%d %H:%M").to_string()
        })
        .unwrap_or_default();
    Ok((count, last))
}

pub(super) fn visit_jsonl_files<F>(root: &Path, callback: &mut F) -> Result<()>
where
    F: FnMut(&Path) -> Result<()>,
{
    if !root.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            visit_jsonl_files(&path, callback)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            callback(&path)?;
        }
    }
    Ok(())
}

pub(super) fn join_args(args: &[OsString]) -> String {
    args.iter()
        .map(|arg| arg.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn ensure_home(env: &Env, account: &str) -> Result<()> {
    fs::create_dir_all(env.account_home(account))?;
    Ok(())
}

pub(super) fn run_capture_json(command: &mut Command, context: &str) -> Result<Value> {
    let output = command.output().with_context(|| context.to_string())?;
    if !output.status.success() {
        bail!(
            "{context}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    serde_json::from_slice(&output.stdout)
        .with_context(|| format!("failed to parse JSON from {context}"))
}

pub(super) fn auth_summary_rows(env: &Env) -> Result<Vec<AuthSummaryRow>> {
    let mut command = Command::new(codex_auth_binary(env)?);
    command.arg("summary").arg("--all").arg("--json");
    let value = run_capture_json(&mut command, "codex-auth summary")?;
    let payload: AuthSummaryPayload = serde_json::from_value(value)?;
    Ok(payload.accounts)
}

pub(super) fn mcp_report(env: &Env) -> Result<Value> {
    let mut command = Command::new(codex_session_binary(env)?);
    command.arg("mcp-report").arg("--json").arg("--all-states");
    run_capture_json(&mut command, "codex-session mcp-report")
}

pub(super) fn janitor_status(env: &Env) -> Result<Value> {
    let mut command = Command::new(codex_session_binary(env)?);
    command.arg("janitor-status").arg("--json");
    run_capture_json(&mut command, "codex-session janitor-status")
}

pub(super) fn runtime_health_report(env: &Env, mode: CleanupMode) -> RuntimeHealthReport {
    cdx_wrapper::runtime_health::inspect_runtime_health(&env.base_home, &env.root, mode)
        .unwrap_or_default()
}

pub(super) fn latest_marker(env: &Env) -> Result<String> {
    let output = Command::new(codex_session_binary(env)?)
        .arg("latest-marker")
        .output()?;
    if !output.status.success() {
        return Ok(String::new());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub(super) fn queue_post_run(
    env: &Env,
    account: &str,
    before_marker: &str,
    explicit_session_id: &str,
) -> Result<()> {
    let mut command = Command::new(codex_session_binary(env)?);
    command
        .arg("queue-post-run")
        .arg(account)
        .arg(before_marker)
        .arg(explicit_session_id);
    let _ = command.status()?;
    Ok(())
}
