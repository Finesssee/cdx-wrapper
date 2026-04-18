use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use super::{
    Env,
    accounts::Account,
    ensure_parent,
    process_usage::{register_process, unregister_process},
    selector::{record_routing_exit_code, record_routing_launch},
    sessions::try_pin_recent_session_for_account,
};
use crate::provider_env::scrub_provider_env;
use crate::{ensure_owner_only_file, resolve_real_codex_bin};

pub fn activate_account(env: &Env, account: &Account) -> Result<()> {
    ensure_parent(&env.shared_auth_file)?;
    fs::copy(&account.auth_file, &env.shared_auth_file).with_context(|| {
        format!(
            "failed to activate auth {} -> {}",
            account.auth_file.display(),
            env.shared_auth_file.display()
        )
    })?;
    ensure_owner_only_file(&env.shared_auth_file)?;
    write_marker(&env.accounts_root.join(".active_account"), &account.key)?;
    write_marker(&env.accounts_root.join(".touched_account"), &account.key)?;
    Ok(())
}

pub fn run_codex(
    env: &Env,
    account: &str,
    args: &[String],
    before_marker: Option<(String, String)>,
    explicit_session_id: Option<&str>,
) -> Result<i32> {
    let mut command = codex_command(env, account, args)?;
    let mut child = command.spawn()?;
    let pid = child.id();
    register_process(env, account, pid)?;
    let _ = record_routing_launch(env, account);

    let allow_session_pin = should_track_session_activity(args);
    let mut pinned = !allow_session_pin || explicit_session_id.is_some();
    if allow_session_pin && explicit_session_id.is_some() {
        let _ = try_pin_recent_session_for_account(
            env,
            account,
            before_marker.clone(),
            explicit_session_id,
        )?;
    }

    loop {
        if let Some(status) = child.try_wait()? {
            unregister_process(env, pid)?;
            let _ = record_routing_exit_code(env, account, status.code());
            return Ok(status.code().unwrap_or(1));
        }
        if !pinned {
            pinned = try_pin_recent_session_for_account(env, account, before_marker.clone(), None)?;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn codex_command(env: &Env, account: &str, args: &[String]) -> Result<Command> {
    let codex = resolve_real_codex_bin()
        .or_else(|| which::which("codex").ok())
        .context("failed to locate codex")?;
    let mut command = Command::new(codex);
    scrub_provider_env(&mut command);
    if let Some(real_codex) = resolve_real_codex_bin() {
        command.env("REAL_CODEX_BIN", real_codex);
    }
    command
        .env("HOME", &env.base_home)
        .env("CDX_ACCOUNT_KEY", account)
        .env(
            "CDX_LAUNCHED_AT",
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        )
        .args(args);
    Ok(command)
}

pub fn should_track_session_activity(args: &[String]) -> bool {
    !args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--help" | "-h" | "help" | "--version" | "-V" | "version"
        )
    })
}

fn write_marker(path: &Path, value: &str) -> Result<()> {
    ensure_parent(path)?;
    crate::atomic_write::atomic_write_bytes(path, format!("{value}\n").as_bytes())
        .with_context(|| format!("failed to write marker {}", path.display()))
}

pub fn native_codex_exists() -> bool {
    which::which("codex").is_ok()
}

pub fn ensure_shared_codex(env: &Env) -> Result<()> {
    if !env.shared_codex_dir.exists() {
        bail!(
            "shared codex dir missing: {}",
            env.shared_codex_dir.display()
        );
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
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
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
            session_pins_file: base.join(".codex/cache/cdx-v2-session-pins.json"),
            activity_state_file: base.join(".codex/cache/cdx-v2-activity.json"),
            process_state_file: base.join(".codex/cache/cdx-v2-processes.json"),
            state_sqlite_file: base.join(".codex/state_5.sqlite"),
            cliproxy_state_dir: base.join("cli-proxy-plus"),
            cliproxy_usage_snapshot: base.join("cli-proxy-plus/logs/codex-usage.latest.json"),
            round_robin_state_file: base.join(".codex/cache/cdx-v2-round-robin.json"),
        }
    }

    #[test]
    fn codex_command_uses_home_without_overriding_real_home() {
        let env = test_env("real-home");
        let args = vec!["--help".to_string()];
        let command = codex_command(&env, "demo--team", &args).expect("command");
        let vars = command
            .get_envs()
            .filter_map(|(key, value)| {
                value.map(|v| {
                    (
                        key.to_string_lossy().into_owned(),
                        v.to_string_lossy().into_owned(),
                    )
                })
            })
            .collect::<std::collections::BTreeMap<_, _>>();

        assert_eq!(vars.get("HOME"), Some(&env.base_home.display().to_string()));
        assert!(!vars.contains_key("REAL_HOME"));
        assert_eq!(vars.get("CDX_ACCOUNT_KEY"), Some(&"demo--team".to_string()));
        assert!(vars.contains_key("CDX_LAUNCHED_AT"));
    }

    #[test]
    fn codex_command_passes_real_codex_bin_override_when_present() {
        let env = test_env("real-codex-bin");
        let fake_bin = env.base_home.join("bin").join("codex-real");
        std::fs::create_dir_all(fake_bin.parent().expect("parent")).expect("mkdir");
        std::fs::write(&fake_bin, "#!/bin/sh\nexit 0\n").expect("write fake bin");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&fake_bin).expect("stat").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_bin, perms).expect("chmod");
        }

        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_bin);
        }
        let command = codex_command(&env, "demo--team", &["--help".to_string()]).expect("command");
        unsafe {
            std::env::remove_var("REAL_CODEX_BIN");
        }

        let vars = command
            .get_envs()
            .filter_map(|(key, value)| {
                value.map(|v| {
                    (
                        key.to_string_lossy().into_owned(),
                        v.to_string_lossy().into_owned(),
                    )
                })
            })
            .collect::<std::collections::BTreeMap<_, _>>();

        assert_eq!(
            vars.get("REAL_CODEX_BIN"),
            Some(&fake_bin.display().to_string())
        );
    }

    #[test]
    fn codex_command_prefers_real_binary_over_wrapper_path() {
        let env = test_env("real-codex-program");
        let fake_bin = env.base_home.join("bin").join("codex-real");
        std::fs::create_dir_all(fake_bin.parent().expect("parent")).expect("mkdir");
        std::fs::write(&fake_bin, "#!/bin/sh\nexit 0\n").expect("write fake bin");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&fake_bin).expect("stat").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_bin, perms).expect("chmod");
        }

        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_bin);
        }
        let command = codex_command(&env, "demo--team", &["--help".to_string()]).expect("command");
        unsafe {
            std::env::remove_var("REAL_CODEX_BIN");
        }

        assert_eq!(command.get_program(), fake_bin.as_os_str());
    }

    #[test]
    #[cfg(unix)]
    fn run_codex_skips_session_pinning_for_help_invocations() {
        let env = test_env("run-codex-help");
        std::fs::create_dir_all(&env.shared_codex_dir).expect("create shared codex dir");
        std::fs::create_dir_all(env.accounts_root.join("cache")).expect("create accounts root");
        if let Some(parent) = env.session_index_file.parent() {
            std::fs::create_dir_all(parent).expect("create session index parent");
        }
        std::fs::write(
            &env.session_index_file,
            "{\"id\":\"bbbbbbbb-2222-2222-2222-222222222222\",\"thread_name\":\"newer\",\"updated_at\":\"2026-04-04T00:00:02Z\"}\n",
        )
        .expect("write session index");

        let fake_bin_dir = env.base_home.join("bin");
        std::fs::create_dir_all(&fake_bin_dir).expect("create fake bin dir");
        let fake_codex = fake_bin_dir.join("codex");
        std::fs::write(
            &fake_codex,
            "#!/bin/sh
exit 0
",
        )
        .expect("write fake codex");
        let mut perms = std::fs::metadata(&fake_codex)
            .expect("stat fake codex")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_codex, perms).expect("chmod fake codex");

        let original_path = std::env::var_os("PATH");
        let new_path = match &original_path {
            Some(path) => format!(
                "{}:{}",
                fake_bin_dir.display(),
                std::path::PathBuf::from(path).display()
            ),
            None => fake_bin_dir.display().to_string(),
        };
        unsafe {
            std::env::set_var("PATH", new_path);
        }
        let result = run_codex(&env, "demo--team", &["--help".to_string()], None, None);
        match original_path {
            Some(path) => unsafe {
                std::env::set_var("PATH", path);
            },
            None => unsafe {
                std::env::remove_var("PATH");
            },
        }

        assert_eq!(result.expect("run codex"), 0);
        assert!(
            !env.session_pins_file.exists(),
            "help and version invocations should not create session pins"
        );
    }

    #[test]
    #[cfg(unix)]
    fn activate_account_mirrors_auth_with_private_permissions() {
        let env = test_env("activate-account-private-auth");
        let account_root = env.accounts_root.join("demo--team");
        let auth_file = account_root.join(".codex").join("auth.json");
        std::fs::create_dir_all(auth_file.parent().expect("auth dir")).expect("mkdir");
        std::fs::write(&auth_file, "{\"tokens\":{\"refresh_token\":\"secret\"}}\n")
            .expect("write auth");

        let account = Account {
            key: "demo--team".to_string(),
            root: account_root,
            auth_file,
            metadata: super::super::accounts::AccountMetadata::default(),
        };

        activate_account(&env, &account).expect("activate account");

        let mode = std::fs::metadata(&env.shared_auth_file)
            .expect("stat shared auth")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(
            std::fs::read_to_string(env.accounts_root.join(".active_account"))
                .expect("read active marker")
                .trim(),
            "demo--team"
        );
        assert_eq!(
            std::fs::read_to_string(env.accounts_root.join(".touched_account"))
                .expect("read touched marker")
                .trim(),
            "demo--team"
        );
    }
}
