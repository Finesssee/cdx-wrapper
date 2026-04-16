use std::env;
use std::path::PathBuf;

use cdx_wrapper::default_base_home;

pub(super) fn cliproxy_repo_home() -> Option<PathBuf> {
    let base_home = default_base_home();
    let candidates = [
        env::var("CLIPROXY_REPO_HOME").ok().map(PathBuf::from),
        env::var("CLIPROXY_HOME").ok().map(PathBuf::from),
        Some(base_home.join("Developer").join("cli-proxy-plus")),
        Some(base_home.join("cli-proxy-plus")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if candidate.join("codex-usage").exists() {
            return Some(candidate.canonicalize().unwrap_or(candidate));
        }
    }
    None
}

pub(super) fn cliproxy_state_home() -> Option<PathBuf> {
    let base_home = default_base_home();
    let candidates = [
        env::var("CLIPROXY_STATE_HOME").ok().map(PathBuf::from),
        env::var("CLIPROXY_HOME").ok().map(PathBuf::from),
        Some(base_home.join("cli-proxy-plus")),
        Some(base_home.join("Developer").join("cli-proxy-plus")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if candidate.join("logs").exists() || candidate.join("auths").exists() {
            return Some(candidate.canonicalize().unwrap_or(candidate));
        }
    }
    None
}

pub(super) fn cliproxy_auth_home() -> Option<PathBuf> {
    let base_home = default_base_home();
    let candidates = [
        env::var("CLIPROXY_AUTH_HOME").ok().map(PathBuf::from),
        env::var("CLIPROXY_REPO_HOME").ok().map(PathBuf::from),
        env::var("CLIPROXY_HOME").ok().map(PathBuf::from),
        Some(base_home.join("Developer").join("cli-proxy-plus")),
        Some(base_home.join("cli-proxy-plus")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if candidate.join("auths").exists() {
            return Some(candidate.canonicalize().unwrap_or(candidate));
        }
    }
    None
}

pub(super) fn cliproxy_auth_dir() -> Option<PathBuf> {
    cliproxy_auth_home().map(|path| path.join("auths"))
}

pub(super) fn cli_proxy_api_auth_dir() -> Option<PathBuf> {
    let explicit_candidates = [
        env::var("CLIPROXY_API_HOME").ok().map(PathBuf::from),
        env::var("CLI_PROXY_API_HOME").ok().map(PathBuf::from),
    ];
    for candidate in explicit_candidates.into_iter().flatten() {
        if candidate.exists() {
            return Some(candidate.canonicalize().unwrap_or(candidate));
        }
    }
    if env::var_os("CLIPROXY_HOME").is_some()
        || env::var_os("CLIPROXY_AUTH_HOME").is_some()
        || env::var_os("CLIPROXY_REPO_HOME").is_some()
        || env::var_os("CLIPROXY_STATE_HOME").is_some()
    {
        return None;
    }
    let candidate = default_base_home().join(".cli-proxy-api");
    if candidate.exists() {
        return Some(candidate.canonicalize().unwrap_or(candidate));
    }
    None
}

pub(super) fn cliproxy_snapshot_dir() -> Option<PathBuf> {
    cliproxy_auth_dir().map(|path| path.join("codex-snapshots"))
}
