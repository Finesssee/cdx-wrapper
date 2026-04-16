//! Shared helpers for scrubbing ambient OpenAI provider env vars from Codex
//! launches.
//!
//! When `cdx` / `cdxr` / the legacy `codex-account` binary activate a saved
//! ChatGPT auth, a machine-global `OPENAI_API_KEY` / `OPENAI_BASE_URL` etc.
//! must not silently hijack the launch. Both the native `codex-account` and
//! the v2 launcher use the same list via this module.
//!
//! Users who *intentionally* want those variables honored (custom proxy or
//! provider setup) can set `CDX_PRESERVE_PROVIDER_ENV=1`.

use std::process::Command;

pub const SCRUBBED_PROVIDER_ENV_VARS: &[&str] = &[
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "OPENAI_API_BASE",
    "OPENAI_BASE_URI",
    "OPENAI_ORGANIZATION",
    "OPENAI_ORG_ID",
    "OPENAI_PROJECT",
];

pub const PRESERVE_PROVIDER_ENV_FLAG: &str = "CDX_PRESERVE_PROVIDER_ENV";

pub fn scrub_provider_env(command: &mut Command) {
    if preserve_provider_env_requested() {
        return;
    }
    for key in SCRUBBED_PROVIDER_ENV_VARS {
        command.env_remove(key);
    }
}

pub fn preserve_provider_env_requested() -> bool {
    env_flag_enabled(PRESERVE_PROVIDER_ENV_FLAG)
}

fn env_flag_enabled(key: &str) -> bool {
    std::env::var_os(key).is_some_and(|value| {
        let normalized = value.to_string_lossy().trim().to_ascii_lowercase();
        !normalized.is_empty() && normalized != "0" && normalized != "false" && normalized != "no"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn scrub_removes_all_known_provider_vars() {
        let _lock = ENV_LOCK.lock().unwrap();
        let mut cmd = Command::new("echo");
        for key in SCRUBBED_PROVIDER_ENV_VARS {
            cmd.env(key, "should-be-removed");
        }
        // SAFETY: single-threaded test under ENV_LOCK.
        unsafe { std::env::remove_var(PRESERVE_PROVIDER_ENV_FLAG) };
        scrub_provider_env(&mut cmd);
        for key in SCRUBBED_PROVIDER_ENV_VARS {
            assert!(
                cmd.get_envs().any(|(k, v)| k == *key && v.is_none()),
                "expected {key} to be explicitly removed"
            );
        }
    }

    #[test]
    fn preserve_flag_disables_scrub() {
        let _lock = ENV_LOCK.lock().unwrap();
        // SAFETY: single-threaded test under ENV_LOCK.
        unsafe { std::env::set_var(PRESERVE_PROVIDER_ENV_FLAG, "1") };
        let mut cmd = Command::new("echo");
        cmd.env("OPENAI_API_KEY", "keep");
        scrub_provider_env(&mut cmd);
        let kept = cmd
            .get_envs()
            .any(|(k, v)| k == "OPENAI_API_KEY" && v == Some("keep".as_ref()));
        assert!(kept, "OPENAI_API_KEY should survive when preserve flag set");
        unsafe { std::env::remove_var(PRESERVE_PROVIDER_ENV_FLAG) };
    }

    #[test]
    fn falsey_preserve_flag_values_do_not_disable_scrub() {
        let _lock = ENV_LOCK.lock().unwrap();
        for falsey in ["", "0", "false", "no", "FALSE"] {
            unsafe { std::env::set_var(PRESERVE_PROVIDER_ENV_FLAG, falsey) };
            assert!(
                !preserve_provider_env_requested(),
                "{falsey:?} should count as disabled"
            );
        }
        unsafe { std::env::remove_var(PRESERVE_PROVIDER_ENV_FLAG) };
    }
}
