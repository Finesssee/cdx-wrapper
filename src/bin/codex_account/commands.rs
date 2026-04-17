use std::ffi::OsString;
use std::io::IsTerminal;
use std::process::{Command, ExitCode};

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use super::Env;
use super::accounts::resolve_account;
use super::binaries::codex_session_binary;
use super::cliproxy_usage::{
    cliproxy_plan_type, cliproxy_state, cliproxy_window_remaining, find_cliproxy_usage_account,
};
use super::metadata::read_metadata;
use super::tool_paths::{quota_tool, usage_tool};
use super::usage_summary::render_usage_summary_text;

pub(super) fn run_quota(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let quota_bin = quota_tool()
        .ok_or_else(|| anyhow!("codex quota tool not configured; set CODEX_QUOTA_TOOL"))?;
    if !quota_bin.exists() {
        bail!(
            "codex quota tool not found or not executable: {}",
            quota_bin.display()
        );
    }
    let mut mode = "selected".to_string();
    let mut email_filters: Vec<String> = Vec::new();
    let mut passthrough: Vec<OsString> = Vec::new();
    let mut iter = args.into_iter().peekable();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy().to_string();
        match text.as_str() {
            "--all" => mode = "all".to_string(),
            "--active" => mode = "active".to_string(),
            "--touched" => mode = "touched".to_string(),
            "--json"
            | "--watch"
            | "--active-only"
            | "--local-only"
            | "--interval"
            | "--warn-primary-below"
            | "--warn-secondary-below"
            | "--base-url"
            | "--management-key"
            | "--auth-dir"
            | "--" => {
                passthrough.push(OsString::from(text));
                passthrough.extend(iter);
                break;
            }
            value if value.starts_with('-') => {
                passthrough.push(OsString::from(value));
                passthrough.extend(iter);
                break;
            }
            account => {
                let resolved = resolve_account(env, account)?;
                let meta = read_metadata(&env.metadata_file(&resolved));
                if meta.email.is_empty() {
                    bail!("saved account has no email metadata: {resolved}");
                }
                email_filters.push(meta.email);
            }
        }
    }

    if email_filters.is_empty() {
        match mode.as_str() {
            "all" => {}
            "active" => {
                let resolved = super::active_account(env)
                    .ok_or_else(|| anyhow!("no active account recorded yet"))?;
                let meta = read_metadata(&env.metadata_file(&resolved));
                if meta.email.is_empty() {
                    bail!("active account has no email metadata: {resolved}");
                }
                email_filters.push(meta.email);
            }
            "touched" => {
                let resolved = super::touched_account(env)
                    .ok_or_else(|| anyhow!("no touched account recorded yet"))?;
                let meta = read_metadata(&env.metadata_file(&resolved));
                if meta.email.is_empty() {
                    bail!("touched account has no email metadata: {resolved}");
                }
                email_filters.push(meta.email);
            }
            _ => {
                if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
                    return super::dispatch_runners::fallback_to_legacy(
                        env,
                        std::iter::once(OsString::from("quota"))
                            .chain(passthrough)
                            .collect(),
                    );
                }
                let status = Command::new(&quota_bin)
                    .arg("--active-only")
                    .args(&passthrough)
                    .status()?;
                return Ok(super::exit_code(status.code()));
            }
        }
    }

    let mut command = Command::new(&quota_bin);
    if mode != "all" {
        for email in email_filters {
            command.arg("--account").arg(email);
        }
    }
    let status = command.args(&passthrough).status()?;
    Ok(super::exit_code(status.code()))
}

pub(super) fn run_usage(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let wants_json = args.iter().any(|arg| arg == "--json");
    let wants_passthrough = args
        .iter()
        .any(|arg| !matches!(arg.to_string_lossy().as_ref(), "--json"));

    if !wants_passthrough {
        let rows = super::account_records(env)?;
        if wants_json {
            println!("{}", serde_json::to_string_pretty(&rows)?);
        } else {
            println!("{}", render_usage_summary_text(&rows));
        }
        return Ok(ExitCode::SUCCESS);
    }

    let live = args.first().map(|arg| arg == "--live").unwrap_or(false);
    let usage_bin = usage_tool(live).ok_or_else(|| {
        if live {
            anyhow!("live usage tool not configured; set AI_USAGE_LIVE_TOOL")
        } else {
            anyhow!("usage tool not configured; set AI_USAGE_TOOL")
        }
    })?;
    if !usage_bin.exists() {
        bail!(
            "ai usage tool not found or not executable: {}",
            usage_bin.display()
        );
    }
    let status = if live {
        let remaining = if args.len() > 1 { &args[1..] } else { &[] };
        if remaining.is_empty() {
            Command::new(&usage_bin).arg("5").status()?
        } else {
            Command::new(&usage_bin).args(remaining).status()?
        }
    } else {
        Command::new(&usage_bin).args(&args).status()?
    };
    Ok(super::exit_code(status.code()))
}

pub(super) fn run_status(env: &Env, account: &str) -> Result<ExitCode> {
    let resolved = match resolve_account(env, account) {
        Ok(resolved) => resolved,
        Err(resolve_err) => {
            if let Some(proxy_account) = find_cliproxy_usage_account(env, account) {
                let state = cliproxy_state(&proxy_account);
                let five = cliproxy_window_remaining(&proxy_account.quota.primary_window);
                let seven = cliproxy_window_remaining(&proxy_account.quota.secondary_window);
                let plan = cliproxy_plan_type(&proxy_account);
                let alerts = if proxy_account.alerts.is_empty() {
                    "-".to_string()
                } else {
                    proxy_account.alerts.join(",")
                };
                println!(
                    "proxy-status: {} | state {} | 5h {} | 7d {} | plan {} | alerts {}",
                    proxy_account.source_account,
                    state,
                    if five >= 0 {
                        format!("{five}%")
                    } else {
                        "-".to_string()
                    },
                    if seven >= 0 {
                        format!("{seven}%")
                    } else {
                        "-".to_string()
                    },
                    if plan.is_empty() {
                        "-".to_string()
                    } else {
                        plan
                    },
                    alerts
                );
                return Ok(ExitCode::SUCCESS);
            }
            return Err(resolve_err);
        }
    };
    let status = super::codex_env_command(env, &resolved)?
        .arg("login")
        .arg("status")
        .status()?;
    Ok(super::exit_code(status.code()))
}

pub(super) fn run_session_passthrough(
    env: &Env,
    subcommand: &str,
    args: Vec<OsString>,
) -> Result<ExitCode> {
    let status = Command::new(codex_session_binary(env)?)
        .arg(subcommand)
        .args(args)
        .status()?;
    Ok(super::exit_code(status.code()))
}

pub(super) fn set_favorite(env: &Env, account: &str, mode: &str) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    let current = read_metadata(&env.metadata_file(&resolved)).favorite;
    let next = match mode {
        "on" | "yes" | "true" | "1" => true,
        "off" | "no" | "false" | "0" => false,
        "toggle" => !current,
        _ => bail!("usage: codex-account favorite <account> [on|off|toggle]"),
    };
    super::set_metadata_value(
        env,
        &resolved,
        "favorite",
        Value::String(if next { "yes" } else { "" }.to_string()),
    )?;
    if next {
        println!("Favorited {}", super::display_name(env, &resolved)?);
    } else {
        println!("Unfavorited {}", super::display_name(env, &resolved)?);
    }
    Ok(())
}

pub(super) fn set_label(env: &Env, account: &str, label: &str) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    super::set_metadata_value(env, &resolved, "label", Value::String(label.to_string()))?;
    println!("Renamed {resolved} -> {label}");
    Ok(())
}

pub(super) fn set_note(env: &Env, account: &str, note: String) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    super::set_metadata_value(env, &resolved, "note", Value::String(note))?;
    println!("Updated note for {}", super::display_name(env, &resolved)?);
    Ok(())
}
