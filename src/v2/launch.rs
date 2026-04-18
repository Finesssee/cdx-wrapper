use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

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
    let real_codex = resolve_real_codex_bin();
    let codex = real_codex
        .clone()
        .or_else(|| which::which("codex").ok())
        .context("failed to locate codex")?;
    let _ = reconcile_stale_models_cache(env, account, &codex);
    let launch_args = with_update_check_disabled(args);
    let mut command = Command::new(codex);
    scrub_provider_env(&mut command);
    if let Some(real_codex) = real_codex {
        command.env("REAL_CODEX_BIN", real_codex);
    }
    command
        .env("HOME", &env.base_home)
        .env("CDX_ACCOUNT_KEY", account)
        .env(
            "CDX_LAUNCHED_AT",
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        )
        .args(&launch_args);
    Ok(command)
}

#[derive(Deserialize)]
struct ModelsCacheVersion {
    client_version: Option<String>,
}

fn reconcile_stale_models_cache(env: &Env, account: &str, codex_bin: &Path) -> Result<()> {
    let Some(installed_version) = installed_codex_version(codex_bin) else {
        return Ok(());
    };

    let mut candidates = vec![env.base_home.join(".codex").join("models_cache.json")];
    candidates.push(
        env.accounts_root
            .join(account)
            .join(".codex")
            .join("models_cache.json"),
    );

    for cache_path in candidates {
        let _ = reconcile_stale_models_cache_file(&cache_path, &installed_version);
    }
    Ok(())
}

fn installed_codex_version(codex_bin: &Path) -> Option<String> {
    let output = Command::new(codex_bin).arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    parse_codex_version(&String::from_utf8(output.stdout).ok()?)
}

fn parse_codex_version(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|token| token.chars().next().is_some_and(|ch| ch.is_ascii_digit()))
        .map(str::to_string)
}

fn reconcile_stale_models_cache_file(cache_path: &Path, installed_version: &str) -> Result<()> {
    let Some(cached_version) = read_models_cache_version(cache_path)? else {
        return Ok(());
    };
    if cached_version == installed_version {
        return Ok(());
    }

    move_stale_models_cache(cache_path, &cached_version, installed_version)?;
    Ok(())
}

fn read_models_cache_version(cache_path: &Path) -> Result<Option<String>> {
    if !cache_path.exists() {
        return Ok(None);
    }
    let contents = fs::read_to_string(cache_path)
        .with_context(|| format!("failed to read models cache {}", cache_path.display()))?;
    let parsed: ModelsCacheVersion = serde_json::from_str(&contents)
        .with_context(|| format!("failed to parse models cache {}", cache_path.display()))?;
    Ok(parsed.client_version)
}

fn move_stale_models_cache(
    cache_path: &Path,
    cached_version: &str,
    installed_version: &str,
) -> Result<PathBuf> {
    let parent = cache_path
        .parent()
        .with_context(|| format!("models cache has no parent: {}", cache_path.display()))?;
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let sanitized_cached = sanitize_version_for_filename(cached_version);
    let sanitized_installed = sanitize_version_for_filename(installed_version);
    let mut backup_path = parent.join(format!(
        "models_cache.json.bak-version-mismatch-{sanitized_cached}-to-{sanitized_installed}-{stamp}"
    ));
    let mut suffix = 1usize;
    while backup_path.exists() {
        backup_path = parent.join(format!(
            "models_cache.json.bak-version-mismatch-{sanitized_cached}-to-{sanitized_installed}-{stamp}-{suffix}"
        ));
        suffix += 1;
    }
    fs::rename(cache_path, &backup_path).with_context(|| {
        format!(
            "failed to move stale models cache {} -> {}",
            cache_path.display(),
            backup_path.display()
        )
    })?;
    Ok(backup_path)
}

fn sanitize_version_for_filename(version: &str) -> String {
    version
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn with_update_check_disabled(args: &[String]) -> Vec<String> {
    if has_update_check_override(args) {
        return args.to_vec();
    }

    let mut launch_args = vec![
        "-c".to_string(),
        "check_for_update_on_startup=false".to_string(),
    ];
    launch_args.extend_from_slice(args);
    launch_args
}

fn has_update_check_override(args: &[String]) -> bool {
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--" {
            break;
        }
        let next = args.get(index + 1);
        if let Some(value) = config_override_value(arg, next) {
            if value
                .trim_start()
                .starts_with("check_for_update_on_startup=")
            {
                return true;
            }
        }
        index += if arg == "-c" || arg == "--config" {
            2
        } else {
            1
        };
    }
    false
}

fn config_override_value<'a>(arg: &'a str, next: Option<&'a String>) -> Option<&'a str> {
    if let Some(value) = arg.strip_prefix("--config=") {
        return Some(value);
    }
    if arg == "-c" || arg == "--config" {
        return next.map(|value| value.as_str());
    }
    None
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
    resolve_real_codex_bin().is_some() || which::which("codex").is_ok()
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

    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        crate::TEST_ENV_LOCK.lock().expect("env lock")
    }

    #[test]
    fn codex_command_uses_home_without_overriding_real_home() {
        let _guard = env_guard();
        let env = test_env("real-home");
        let fake_bin = env.base_home.join("bin").join("codex-real");
        std::fs::create_dir_all(fake_bin.parent().expect("parent")).expect("mkdir");
        std::fs::write(&fake_bin, "#!/bin/sh\nexit 0\n").expect("write fake bin");
        #[cfg(unix)]
        {
            let mut perms = std::fs::metadata(&fake_bin).expect("stat").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_bin, perms).expect("chmod");
        }
        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_bin);
        }
        let args = vec!["--help".to_string()];
        let command = codex_command(&env, "demo--team", &args).expect("command");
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

        assert_eq!(vars.get("HOME"), Some(&env.base_home.display().to_string()));
        assert!(!vars.contains_key("REAL_HOME"));
        assert_eq!(vars.get("CDX_ACCOUNT_KEY"), Some(&"demo--team".to_string()));
        assert!(vars.contains_key("CDX_LAUNCHED_AT"));
    }

    #[test]
    fn codex_command_passes_real_codex_bin_override_when_present() {
        let _guard = env_guard();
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
        let _guard = env_guard();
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
    fn parse_codex_version_extracts_semver_token() {
        assert_eq!(
            parse_codex_version("codex-cli 0.121.0\n"),
            Some("0.121.0".to_string())
        );
        assert_eq!(parse_codex_version("Codex CLI\n"), None);
    }

    #[test]
    fn with_update_check_disabled_appends_override_by_default() {
        let args = vec!["resume".to_string(), "--last".to_string()];
        assert_eq!(
            with_update_check_disabled(&args),
            vec![
                "-c".to_string(),
                "check_for_update_on_startup=false".to_string(),
                "resume".to_string(),
                "--last".to_string(),
            ]
        );
    }

    #[test]
    fn with_update_check_disabled_respects_existing_override() {
        let args = vec![
            "resume".to_string(),
            "--config".to_string(),
            "check_for_update_on_startup=true".to_string(),
        ];
        assert_eq!(with_update_check_disabled(&args), args);
    }

    #[test]
    fn with_update_check_disabled_inserts_override_before_double_dash_payload() {
        let args = vec![
            "exec".to_string(),
            "--".to_string(),
            "printf".to_string(),
            "-c".to_string(),
            "check_for_update_on_startup=true".to_string(),
        ];
        assert_eq!(
            with_update_check_disabled(&args),
            vec![
                "-c".to_string(),
                "check_for_update_on_startup=false".to_string(),
                "exec".to_string(),
                "--".to_string(),
                "printf".to_string(),
                "-c".to_string(),
                "check_for_update_on_startup=true".to_string(),
            ]
        );
    }

    #[test]
    #[cfg(unix)]
    fn native_codex_exists_uses_real_codex_override_without_path_entry() {
        let _guard = env_guard();
        let env = test_env("native-codex-exists");
        let fake_bin = env.base_home.join("bin").join("codex-real");
        std::fs::create_dir_all(fake_bin.parent().expect("parent")).expect("mkdir");
        std::fs::write(&fake_bin, "#!/bin/sh\nexit 0\n").expect("write fake bin");
        let mut perms = std::fs::metadata(&fake_bin).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_bin, perms).expect("chmod");

        unsafe {
            std::env::set_var("REAL_HOME", &env.base_home);
            std::env::set_var("HOME", &env.base_home);
            std::env::set_var("REAL_CODEX_BIN", &fake_bin);
            std::env::set_var("PATH", "/usr/bin:/bin");
        }
        let exists = native_codex_exists();
        unsafe {
            std::env::remove_var("REAL_HOME");
            std::env::remove_var("HOME");
            std::env::remove_var("REAL_CODEX_BIN");
            std::env::remove_var("PATH");
        }

        assert!(
            exists,
            "expected REAL_CODEX_BIN override to count as native Codex"
        );
    }

    #[test]
    fn reconcile_stale_models_cache_file_moves_mismatched_cache() {
        let env = test_env("stale-cache-move");
        let cache_path = env.base_home.join(".codex").join("models_cache.json");
        std::fs::create_dir_all(cache_path.parent().expect("cache parent")).expect("mkdir");
        std::fs::write(&cache_path, r#"{"client_version":"0.118.0","models":[]}"#)
            .expect("write cache");

        reconcile_stale_models_cache_file(&cache_path, "0.121.0").expect("reconcile");

        assert!(!cache_path.exists(), "stale cache should be moved aside");
        let backups = std::fs::read_dir(cache_path.parent().expect("cache parent"))
            .expect("read cache dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("models_cache.json.bak-version-mismatch-"))
            })
            .collect::<Vec<_>>();
        assert_eq!(backups.len(), 1, "expected exactly one moved backup");
    }

    #[test]
    fn reconcile_stale_models_cache_file_keeps_matching_cache() {
        let env = test_env("matching-cache-keep");
        let cache_path = env.base_home.join(".codex").join("models_cache.json");
        std::fs::create_dir_all(cache_path.parent().expect("cache parent")).expect("mkdir");
        std::fs::write(&cache_path, r#"{"client_version":"0.121.0","models":[]}"#)
            .expect("write cache");

        reconcile_stale_models_cache_file(&cache_path, "0.121.0").expect("reconcile");

        assert!(cache_path.exists(), "matching cache should stay in place");
    }

    #[test]
    #[cfg(unix)]
    fn codex_command_reconciles_shared_and_account_models_cache_before_launch() {
        let _guard = env_guard();
        let env = test_env("command-reconciles-cache");
        let fake_bin = env.base_home.join("bin").join("codex-real");
        std::fs::create_dir_all(fake_bin.parent().expect("parent")).expect("mkdir");
        std::fs::write(
            &fake_bin,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\n  echo 'codex-cli 0.121.0'\n  exit 0\nfi\nexit 0\n",
        )
        .expect("write fake bin");
        let mut perms = std::fs::metadata(&fake_bin).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_bin, perms).expect("chmod");

        let shared_cache = env.base_home.join(".codex").join("models_cache.json");
        std::fs::create_dir_all(shared_cache.parent().expect("shared parent")).expect("mkdir");
        std::fs::write(&shared_cache, r#"{"client_version":"0.118.0"}"#).expect("write shared");

        let account_cache = env
            .accounts_root
            .join("demo--team")
            .join(".codex")
            .join("models_cache.json");
        std::fs::create_dir_all(account_cache.parent().expect("account parent")).expect("mkdir");
        std::fs::write(&account_cache, r#"{"client_version":"0.118.0"}"#).expect("write account");

        unsafe {
            std::env::set_var("REAL_CODEX_BIN", &fake_bin);
        }
        let _ = codex_command(&env, "demo--team", &["resume".to_string()]).expect("command");
        unsafe {
            std::env::remove_var("REAL_CODEX_BIN");
        }

        assert!(!shared_cache.exists(), "shared stale cache should be moved");
        assert!(
            !account_cache.exists(),
            "account stale cache should be moved"
        );
    }

    #[test]
    #[cfg(unix)]
    fn run_codex_skips_session_pinning_for_help_invocations() {
        let _guard = env_guard();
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
