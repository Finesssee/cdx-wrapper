use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use super::{
    Env,
    accounts::discover_all,
    launch::{LaunchLock, activate_account, reconcile_active_account_auth},
};
use crate::provider_env::scrub_provider_env;
use crate::resolve_real_codex_bin;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageSnapshot {
    pub schema_version: u32,
    pub account: String,
    pub source: String,
    pub captured_at: String,
    pub raw_summary: Option<String>,
    pub error: Option<String>,
}

pub fn run_active_usage(env: &Env, json: bool) -> Result<i32> {
    let account = active_account(env).ok_or_else(|| anyhow!("no active account recorded yet"))?;
    match LaunchLock::acquire(env, &account, "cdxusage") {
        Ok(_lock) => {
            let snapshot = capture_usage(env, &account)?;
            write_cache(env, &account, &snapshot)?;
            print_snapshot(&snapshot, json)?;
            Ok(if snapshot.error.is_some() { 1 } else { 0 })
        }
        Err(_) => {
            if let Some(snapshot) = read_cache(env, &account) {
                if json {
                    println!("{}", serde_json::to_string_pretty(&snapshot)?);
                } else {
                    println!(
                        "{}",
                        snapshot
                            .raw_summary
                            .as_deref()
                            .unwrap_or("usage unavailable while cdx session is active")
                    );
                    println!("stale: cdx session is active");
                }
                return Ok(0);
            }
            bail!("usage unavailable while cdx session is active");
        }
    }
}

fn capture_usage(env: &Env, account_key: &str) -> Result<UsageSnapshot> {
    reconcile_active_account_auth(env)?;
    let account = discover_all(env)?
        .into_iter()
        .find(|account| account.key == account_key)
        .ok_or_else(|| anyhow!("active account not found: {account_key}"))?;
    activate_account(env, &account)?;

    let result = run_status_command(env);
    let captured_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut snapshot = UsageSnapshot {
        schema_version: 1,
        account: account_key.to_string(),
        source: "status_stdin".to_string(),
        captured_at,
        raw_summary: None,
        error: None,
    };
    match result {
        Ok(output) => {
            let summary = summarize_status_output(&output);
            if summary.is_empty() {
                snapshot.error = Some("status output was empty or unparseable".to_string());
                snapshot.raw_summary = Some(output);
            } else {
                snapshot.raw_summary = Some(summary);
            }
        }
        Err(err) => {
            snapshot.error = Some(err.to_string());
        }
    }
    Ok(snapshot)
}

fn run_status_command(env: &Env) -> Result<String> {
    let codex = resolve_real_codex_bin()
        .or_else(|| which::which("codex").ok())
        .context("failed to locate codex")?;
    let mut command = Command::new(codex);
    scrub_provider_env(&mut command);
    command
        .env("HOME", &env.base_home)
        .env_remove("CODEX_HOME")
        .env_remove("CODEX_SQLITE_HOME")
        .arg("-c")
        .arg(r#"cli_auth_credentials_store="file""#)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(b"/status\n/quit\n")?;
    }
    let timeout = Duration::from_secs(
        std::env::var("CDX_USAGE_TIMEOUT_SECONDS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(15),
    );
    let started = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            let output = child.wait_with_output()?;
            let mut text = String::from_utf8_lossy(&output.stdout).to_string();
            if text.trim().is_empty() {
                text = String::from_utf8_lossy(&output.stderr).to_string();
            }
            return Ok(text);
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            bail!("status probe timed out");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn summarize_status_output(output: &str) -> String {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("limit")
                || lower.contains("usage")
                || lower.contains("reset")
                || lower.contains("credit")
                || lower.contains("plan")
                || lower.contains("window")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn active_account(env: &Env) -> Option<String> {
    fs::read_to_string(env.accounts_root.join(".active_account"))
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn cache_file(env: &Env, account: &str) -> std::path::PathBuf {
    env.accounts_root.join(account).join(".codex-usage.json")
}

fn write_cache(env: &Env, account: &str, snapshot: &UsageSnapshot) -> Result<()> {
    let path = cache_file(env, account);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    crate::atomic_write::atomic_write_bytes(
        &path,
        format!("{}\n", serde_json::to_string_pretty(snapshot)?).as_bytes(),
    )
}

fn read_cache(env: &Env, account: &str) -> Option<UsageSnapshot> {
    serde_json::from_str(&fs::read_to_string(cache_file(env, account)).ok()?).ok()
}

fn print_snapshot(snapshot: &UsageSnapshot, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(snapshot)?);
        return Ok(());
    }
    if let Some(summary) = &snapshot.raw_summary {
        println!("{summary}");
    }
    if let Some(error) = &snapshot.error {
        eprintln!("usage unavailable: {error}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_env(name: &str) -> Env {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdx-v2-usage-{name}-{nonce}"));
        Env {
            base_home: base.clone(),
            accounts_root: base.join(".codex-accounts"),
            shared_codex_dir: base.join(".codex"),
            shared_auth_file: base.join(".codex/auth.json"),
            session_index_file: base.join(".codex/session_index.jsonl"),
            session_pins_file: base.join(".codex/cache/pins.json"),
            activity_state_file: base.join(".codex/cache/activity.json"),
            process_state_file: base.join(".codex/cache/process.json"),
            state_sqlite_file: base.join(".codex/state_5.sqlite"),
            cliproxy_state_dir: base.join("cli-proxy-plus"),
            cliproxy_usage_snapshot: base.join("cli-proxy-plus/logs/codex-usage.latest.json"),
            round_robin_state_file: base.join(".codex/cache/round-robin.json"),
        }
    }

    fn write_executable(path: &std::path::Path, body: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, body).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    #[test]
    fn summarize_status_keeps_usage_lines() {
        assert_eq!(
            summarize_status_output("hello\n5h limit: 20% used\nresets in 2h\n"),
            "5h limit: 20% used\nresets in 2h"
        );
    }

    #[test]
    #[cfg(unix)]
    fn active_usage_captures_and_caches_status() {
        let _guard = crate::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let env = test_env("capture");
        let account_auth = env.accounts_root.join("alice/.codex/auth.json");
        fs::create_dir_all(account_auth.parent().unwrap()).unwrap();
        fs::write(
            &account_auth,
            "{\"agent_identity\":{\"account_id\":\"acct-alice\"},\"tokens\":{}}\n",
        )
        .unwrap();
        fs::create_dir_all(&env.accounts_root).unwrap();
        fs::write(env.accounts_root.join(".active_account"), "alice\n").unwrap();
        let fake_codex = env.base_home.join("fake-bin/codex");
        write_executable(
            &fake_codex,
            "#!/bin/sh\nset -eu\nif [ \"${CODEX_HOME+x}\" = x ]; then exit 2; fi\ncat >/dev/null\nprintf '%s\n' 'Plan: Pro' '5h limit: 10% used' 'resets in 1h'\n",
        );
        let previous = std::env::var_os("REAL_CODEX_BIN");
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_codex);
        }
        let code = run_active_usage(&env, true).unwrap();
        match previous {
            Some(value) => unsafe { std::env::set_var("REAL_CODEX_BIN", value) },
            None => unsafe { std::env::remove_var("REAL_CODEX_BIN") },
        }

        assert_eq!(code, 0);
        let cache = fs::read_to_string(env.accounts_root.join("alice/.codex-usage.json")).unwrap();
        assert!(cache.contains("5h limit"));
    }
}
