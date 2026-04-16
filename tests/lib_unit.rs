//! Unit tests for stable public API in `cdx_wrapper::lib` and `cdx_wrapper::app_server`.
//!
//! These test only behavior that's locked in the currently-committed public
//! surface (path resolution, env var precedence, owner-only perms, probe
//! round-trips). They are intentionally conservative so they survive the
//! upcoming module extraction in Track A.

use std::fs;
use std::sync::Mutex;

use cdx_wrapper::app_server::{
    AppServerAccountSnapshot, AppServerInstanceLedger, AppServerProbeRecord,
    AppServerRateLimitSnapshot, default_cache_dir, instance_path, instances_dir, load_instances,
    load_probe, probe_path, probes_dir, write_instance, write_probe,
};
use cdx_wrapper::{ShellKind, default_base_home, ensure_owner_only_file};
use tempfile::TempDir;

/// Serialize tests that mutate shared env vars. `cargo test` runs tests in
/// parallel within one binary; without this, two `default_base_home_*` tests
/// can race on `CODEX_BASE_HOME`.
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Guard that saves a set of env vars and restores them on drop. Rust tests run
/// in parallel within a binary, so env-driven behavior needs serialized access;
/// we keep each test using disjoint var names where possible.
struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    fn capture(vars: &[&'static str]) -> Self {
        let saved = vars.iter().map(|v| (*v, std::env::var(v).ok())).collect();
        Self { saved }
    }
    fn set(&self, key: &str, value: &str) {
        // SAFETY: tests that share env-var namespace must not run concurrently.
        // We scope all mutations through a single EnvGuard and never hand the
        // key out to other threads.
        unsafe { std::env::set_var(key, value) };
    }
    fn remove(&self, key: &str) {
        unsafe { std::env::remove_var(key) };
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            match v {
                Some(val) => unsafe { std::env::set_var(k, val) },
                None => unsafe { std::env::remove_var(k) },
            }
        }
    }
}

#[test]
fn shell_kind_parse_covers_aliases_and_case() {
    assert_eq!(
        ShellKind::parse("bash").unwrap() as i32,
        ShellKind::Bash as i32
    );
    assert_eq!(
        ShellKind::parse("BASH").unwrap() as i32,
        ShellKind::Bash as i32
    );
    assert_eq!(
        ShellKind::parse(" zsh \t").unwrap() as i32,
        ShellKind::Zsh as i32
    );
    assert_eq!(
        ShellKind::parse("PowerShell").unwrap() as i32,
        ShellKind::PowerShell as i32
    );
    assert_eq!(
        ShellKind::parse("pwsh").unwrap() as i32,
        ShellKind::PowerShell as i32
    );
    assert_eq!(
        ShellKind::parse("ps1").unwrap() as i32,
        ShellKind::PowerShell as i32
    );
    assert!(ShellKind::parse("fish").is_err());
    assert!(ShellKind::parse("").is_err());
}

#[test]
fn default_base_home_prefers_codex_base_home() {
    let _lock = ENV_LOCK.lock().unwrap();
    let guard = EnvGuard::capture(&[
        "CODEX_BASE_HOME",
        "REAL_HOME",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "HOME",
    ]);
    let tmp = TempDir::new().unwrap();
    for k in ["REAL_HOME", "USERPROFILE", "HOME"] {
        guard.remove(k);
    }
    guard.set("CODEX_BASE_HOME", tmp.path().to_str().unwrap());
    let home = default_base_home();
    assert_eq!(
        home.canonicalize().unwrap(),
        tmp.path().canonicalize().unwrap()
    );
}

#[test]
fn default_base_home_falls_back_to_real_home() {
    let _lock = ENV_LOCK.lock().unwrap();
    let guard = EnvGuard::capture(&[
        "CODEX_BASE_HOME",
        "REAL_HOME",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "HOME",
    ]);
    let tmp = TempDir::new().unwrap();
    guard.remove("CODEX_BASE_HOME");
    guard.set("REAL_HOME", tmp.path().to_str().unwrap());
    let home = default_base_home();
    assert_eq!(
        home.canonicalize().unwrap(),
        tmp.path().canonicalize().unwrap()
    );
}

#[cfg(unix)]
#[test]
fn ensure_owner_only_file_sets_0600() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("secret");
    fs::write(&path, "x").unwrap();
    ensure_owner_only_file(&path).unwrap();
    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "expected 0600, got {mode:o}");
}

#[test]
fn probe_path_layout_is_stable() {
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = TempDir::new().unwrap();
    let guard = EnvGuard::capture(&["CODEX_APP_SERVER_CACHE_DIR", "XDG_CACHE_HOME"]);
    guard.remove("CODEX_APP_SERVER_CACHE_DIR");
    guard.remove("XDG_CACHE_HOME");

    let cache = default_cache_dir(tmp.path());
    assert_eq!(
        cache,
        tmp.path()
            .join(".cache")
            .join("codex-account-tracking")
            .join("app-server")
    );
    assert_eq!(probes_dir(tmp.path()), cache.join("probes"));

    let probe = probe_path(tmp.path(), "my-account");
    assert_eq!(probe.file_name().unwrap(), "my-account.v1.json");
    let instance = instance_path(tmp.path(), "inst-xyz");
    assert_eq!(instance.file_name().unwrap(), "inst-xyz.v1.json");
}

#[test]
fn probe_path_honors_codex_app_server_cache_dir_override() {
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = TempDir::new().unwrap();
    let guard = EnvGuard::capture(&["CODEX_APP_SERVER_CACHE_DIR", "XDG_CACHE_HOME"]);
    let override_dir = tmp.path().join("custom");
    guard.set("CODEX_APP_SERVER_CACHE_DIR", override_dir.to_str().unwrap());
    let cache = default_cache_dir(tmp.path());
    assert_eq!(cache, override_dir);
}

#[test]
fn write_then_load_probe_roundtrips() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("probe.v1.json");
    let probe = AppServerProbeRecord {
        version: 1,
        source: "test".into(),
        account: Some(AppServerAccountSnapshot {
            auth_mode: Some("chatgpt".into()),
            email: Some("x@example.com".into()),
            plan_type: Some("plus".into()),
        }),
        rate_limits: Some(AppServerRateLimitSnapshot::default()),
        ..Default::default()
    };
    write_probe(&path, &probe).unwrap();
    let loaded = load_probe(&path).unwrap().expect("probe should exist");
    assert_eq!(loaded.version, 1);
    let acct = loaded.account.expect("account snapshot");
    assert_eq!(acct.plan_type.as_deref(), Some("plus"));
    assert_eq!(acct.email.as_deref(), Some("x@example.com"));
}

#[test]
fn load_probe_returns_none_for_missing_file() {
    let tmp = TempDir::new().unwrap();
    let missing = tmp.path().join("does-not-exist.v1.json");
    assert!(load_probe(&missing).unwrap().is_none());
}

#[test]
fn default_cache_dir_honors_xdg_cache_home_over_base_home() {
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = TempDir::new().unwrap();
    let xdg = tmp.path().join("xdg");
    let guard = EnvGuard::capture(&["CODEX_APP_SERVER_CACHE_DIR", "XDG_CACHE_HOME"]);
    guard.remove("CODEX_APP_SERVER_CACHE_DIR");
    guard.set("XDG_CACHE_HOME", xdg.to_str().unwrap());
    let cache = default_cache_dir(tmp.path());
    assert_eq!(cache, xdg.join("codex-account-tracking").join("app-server"));
}

#[test]
fn load_probe_errors_on_corrupt_json() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("bad.v1.json");
    fs::write(&path, "{not-json").unwrap();
    let err = load_probe(&path).unwrap_err();
    assert!(
        format!("{err:#}").contains("failed to parse probe"),
        "unexpected error: {err:#}"
    );
}

#[test]
fn load_probe_recovers_stale_temp_sidecar() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("probe.v1.json");
    let probe = AppServerProbeRecord {
        version: 1,
        source: "test".into(),
        ..Default::default()
    };
    write_probe(&path, &probe).unwrap();
    // leave a stray *.tmp.* sidecar — the probe reader should ignore it.
    let stray = tmp.path().join("probe.v1.json.tmp.123");
    fs::write(&stray, "garbage").unwrap();
    let loaded = load_probe(&path).unwrap().expect("probe should exist");
    assert_eq!(loaded.version, 1);
}

#[test]
fn load_instances_returns_empty_when_dir_missing() {
    let tmp = TempDir::new().unwrap();
    let ledgers = load_instances(tmp.path()).unwrap();
    assert!(ledgers.is_empty());
}

#[test]
fn load_instances_round_trips_written_ledger() {
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = TempDir::new().unwrap();
    let guard = EnvGuard::capture(&["CODEX_APP_SERVER_CACHE_DIR", "XDG_CACHE_HOME"]);
    guard.remove("CODEX_APP_SERVER_CACHE_DIR");
    guard.remove("XDG_CACHE_HOME");

    let ledger = AppServerInstanceLedger {
        version: 1,
        source: "test".into(),
        instance_id: "inst-1".into(),
        managed: true,
        ..Default::default()
    };
    let path = instance_path(tmp.path(), "inst-1");
    write_instance(&path, &ledger).unwrap();

    // Also drop a non-JSON file in the dir; loader should skip it.
    let junk = instances_dir(tmp.path()).join("README");
    fs::write(&junk, "skip me").unwrap();

    let ledgers = load_instances(tmp.path()).unwrap();
    assert_eq!(ledgers.len(), 1);
    assert_eq!(ledgers[0].instance_id, "inst-1");
    assert!(ledgers[0].managed);
}

#[test]
fn probes_and_instances_dirs_are_distinct_siblings() {
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = TempDir::new().unwrap();
    let guard = EnvGuard::capture(&["CODEX_APP_SERVER_CACHE_DIR", "XDG_CACHE_HOME"]);
    guard.remove("CODEX_APP_SERVER_CACHE_DIR");
    guard.remove("XDG_CACHE_HOME");

    let p = probes_dir(tmp.path());
    let i = instances_dir(tmp.path());
    assert_ne!(p, i);
    assert_eq!(p.parent(), i.parent());
    assert_eq!(p.file_name().unwrap(), "probes");
    assert_eq!(i.file_name().unwrap(), "instances");
}

#[test]
fn load_instances_skips_corrupt_ledgers_without_blanking_others() {
    let _lock = ENV_LOCK.lock().unwrap();
    let tmp = TempDir::new().unwrap();
    let guard = EnvGuard::capture(&["CODEX_APP_SERVER_CACHE_DIR", "XDG_CACHE_HOME"]);
    guard.remove("CODEX_APP_SERVER_CACHE_DIR");
    guard.remove("XDG_CACHE_HOME");

    let good = AppServerInstanceLedger {
        version: 1,
        source: "ok".into(),
        instance_id: "good-1".into(),
        managed: true,
        ..Default::default()
    };
    let good_path = instance_path(tmp.path(), "good-1");
    write_instance(&good_path, &good).unwrap();

    let bad_path = instance_path(tmp.path(), "bad-1");
    fs::write(&bad_path, "{this is not valid json").unwrap();

    let ledgers = load_instances(tmp.path()).unwrap();
    assert_eq!(
        ledgers.len(),
        1,
        "corrupt ledger must not blank the good one"
    );
    assert_eq!(ledgers[0].instance_id, "good-1");
}
