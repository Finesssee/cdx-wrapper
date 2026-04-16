use std::env;
use std::path::PathBuf;

use anyhow::{Context, Result};

use super::cliproxy_paths::cliproxy_repo_home;

pub(super) fn find_command(name: &str) -> Result<PathBuf> {
    which::which(name).with_context(|| format!("failed to locate {name}"))
}

pub(super) fn quota_tool() -> Option<PathBuf> {
    env::var("CODEX_QUOTA_TOOL")
        .ok()
        .map(PathBuf::from)
        .or_else(|| cliproxy_repo_home().map(|path| path.join("codex-usage")))
}

pub(super) fn usage_tool(live: bool) -> Option<PathBuf> {
    if live {
        env::var("AI_USAGE_LIVE_TOOL")
            .ok()
            .map(PathBuf::from)
            .or_else(|| cliproxy_repo_home().map(|path| path.join("ai-usage-live")))
    } else {
        env::var("AI_USAGE_TOOL")
            .ok()
            .map(PathBuf::from)
            .or_else(|| cliproxy_repo_home().map(|path| path.join("ai-usage")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_command_missing_tool_errors() {
        let result = find_command("this-binary-should-not-exist-xyz-123");
        assert!(result.is_err());
    }

    #[test]
    fn quota_tool_env_override_beats_discovery() {
        // SAFETY: test-only mutation of process env.
        unsafe {
            env::set_var("CODEX_QUOTA_TOOL", "/tmp/fake-quota-xyz");
        }
        let path = quota_tool().unwrap();
        assert_eq!(path, PathBuf::from("/tmp/fake-quota-xyz"));
        unsafe {
            env::remove_var("CODEX_QUOTA_TOOL");
        }
    }
}
