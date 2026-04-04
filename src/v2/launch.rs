use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};

use super::{Env, accounts::Account, ensure_parent};

pub fn activate_account(env: &Env, account: &Account) -> Result<()> {
    ensure_parent(&env.shared_auth_file)?;
    fs::copy(&account.auth_file, &env.shared_auth_file).with_context(|| {
        format!(
            "failed to activate auth {} -> {}",
            account.auth_file.display(),
            env.shared_auth_file.display()
        )
    })?;
    Ok(())
}

pub fn run_codex(env: &Env, args: &[String]) -> Result<i32> {
    let mut command = codex_command(env, args)?;
    let status = command.status()?;
    Ok(status.code().unwrap_or(1))
}

fn codex_command(env: &Env, args: &[String]) -> Result<Command> {
    let codex = which::which("codex").context("failed to locate codex")?;
    let mut command = Command::new(codex);
    command
        .env("HOME", &env.base_home)
        .env("REAL_HOME", &env.base_home)
        .args(args);
    Ok(command)
}

pub fn native_codex_exists() -> bool {
    which::which("codex").is_ok()
}

pub fn ensure_shared_codex(env: &Env) -> Result<()> {
    if !env.shared_codex_dir.exists() {
        bail!("shared codex dir missing: {}", env.shared_codex_dir.display());
    }
    Ok(())
}

pub fn error_exit<T>(message: impl Into<String>) -> Result<T> {
    Err(anyhow!(message.into()))
}

#[allow(dead_code)]
fn _assert_path(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_env(name: &str) -> Env {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdx-v2-launch-{name}-{nonce}"));
        Env {
            base_home: base.clone(),
            accounts_root: base.join(".codex-accounts"),
            shared_codex_dir: base.join(".codex"),
            shared_auth_file: base.join(".codex/auth.json"),
            session_index_file: base.join(".codex/session_index.jsonl"),
            state_sqlite_file: base.join(".codex/state_5.sqlite"),
            cliproxy_state_dir: base.join("cli-proxy-plus"),
            cliproxy_usage_snapshot: base.join("cli-proxy-plus/logs/codex-usage.latest.json"),
            round_robin_state_file: base.join(".codex/cache/cdx-v2-round-robin.json"),
        }
    }

    #[test]
    fn codex_command_sets_real_home_to_bypass_wrapper_recursion() {
        let env = test_env("real-home");
        let args = vec!["--help".to_string()];
        let command = codex_command(&env, &args).expect("command");
        let vars = command
            .get_envs()
            .filter_map(|(key, value)| value.map(|v| (key.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())))
            .collect::<std::collections::BTreeMap<_, _>>();

        assert_eq!(vars.get("HOME"), Some(&env.base_home.display().to_string()));
        assert_eq!(vars.get("REAL_HOME"), Some(&env.base_home.display().to_string()));
    }
}
