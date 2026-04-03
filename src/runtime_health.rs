use std::path::Path;

use anyhow::Result;
use serde::Serialize;

#[cfg(target_os = "linux")]
use std::collections::{BTreeMap, BTreeSet, VecDeque};
#[cfg(target_os = "linux")]
use std::ffi::OsStr;
#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
const LEGACY_RUNTIME_MARKER: &str = "/usr/lib/node_modules/@openai/codex";
#[cfg(target_os = "linux")]
const REQUIRED_HELPERS: &[&str] = &[
    "apply_patch",
    "applypatch",
    "codex-execve-wrapper",
    "codex-linux-sandbox",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CleanupMode {
    Observe,
    Mutate,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RuntimeHealthReport {
    pub supported: bool,
    pub stale_groups_found: usize,
    pub stale_processes_found: usize,
    pub stale_groups_killed: usize,
    pub stale_processes_killed: usize,
    pub broken_helper_dirs_found: usize,
    pub broken_helper_dirs_pruned: usize,
    pub remaining_stale_groups: usize,
    pub affected_accounts: Vec<String>,
    pub remaining_accounts: Vec<String>,
    pub cleaned_accounts: Vec<String>,
    pub stale_root_pids: Vec<i32>,
    pub remaining_root_pids: Vec<i32>,
    pub broken_arg0_dirs: Vec<String>,
    pub pruned_arg0_dirs: Vec<String>,
    pub auto_kill_ran: bool,
    pub auto_prune_ran: bool,
}

impl RuntimeHealthReport {
    pub fn status_for_account(&self, account: &str) -> &'static str {
        if !self.supported {
            return "unsupported";
        }
        if self.remaining_accounts.iter().any(|item| item == account) {
            return "stale-remaining";
        }
        if self.cleaned_accounts.iter().any(|item| item == account) {
            return "stale-killed";
        }
        "ok"
    }

    pub fn changed(&self) -> bool {
        self.stale_groups_killed > 0 || self.broken_helper_dirs_pruned > 0
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
struct ProcessSnapshot {
    pid: i32,
    ppid: i32,
    account: String,
    path_entries: Vec<PathBuf>,
    stale: bool,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Default)]
struct HelperDirState {
    broken_helpers: Vec<String>,
}

#[cfg(target_os = "linux")]
impl HelperDirState {
    fn is_broken(&self) -> bool {
        !self.broken_helpers.is_empty()
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Default)]
struct PathClassification {
    has_legacy_runtime_path: bool,
    broken_arg0_dirs: BTreeSet<PathBuf>,
}

#[cfg(target_os = "linux")]
pub fn inspect_runtime_health(
    base_home: &Path,
    account_root: &Path,
    mode: CleanupMode,
) -> Result<RuntimeHealthReport> {
    inspect_runtime_health_linux(base_home, account_root, mode)
}

#[cfg(not(target_os = "linux"))]
pub fn inspect_runtime_health(
    _base_home: &Path,
    _account_root: &Path,
    _mode: CleanupMode,
) -> Result<RuntimeHealthReport> {
    Ok(RuntimeHealthReport::default())
}

#[cfg(target_os = "linux")]
fn inspect_runtime_health_linux(
    base_home: &Path,
    account_root: &Path,
    mode: CleanupMode,
) -> Result<RuntimeHealthReport> {
    let mut helper_cache = BTreeMap::new();
    let initial_processes = collect_processes(account_root, &mut helper_cache)?;
    let initial_roots = stale_root_pids(&initial_processes);
    let initial_broken_dirs =
        discover_broken_arg0_dirs(base_home, &initial_processes, &mut helper_cache);
    let initial_accounts = accounts_for_roots(&initial_roots, &initial_processes);

    let mut report = RuntimeHealthReport {
        supported: true,
        stale_groups_found: initial_roots.len(),
        stale_processes_found: stale_process_count(&initial_processes),
        broken_helper_dirs_found: initial_broken_dirs.len(),
        affected_accounts: initial_accounts.clone(),
        stale_root_pids: initial_roots.iter().copied().collect(),
        broken_arg0_dirs: initial_broken_dirs
            .iter()
            .map(|path| path.display().to_string())
            .collect(),
        ..RuntimeHealthReport::default()
    };

    if mode == CleanupMode::Observe {
        report.remaining_stale_groups = report.stale_groups_found;
        report.remaining_accounts = initial_accounts;
        report.remaining_root_pids = report.stale_root_pids.clone();
        return Ok(report);
    }

    let current_pid = std::process::id() as i32;
    kill_stale_groups(&initial_roots, &initial_processes, current_pid);

    let mut after_kill_cache = BTreeMap::new();
    let after_kill_processes = collect_processes(account_root, &mut after_kill_cache)?;
    let remaining_roots = stale_root_pids(&after_kill_processes);
    let remaining_accounts = accounts_for_roots(&remaining_roots, &after_kill_processes);
    let pruned_dirs =
        prune_broken_arg0_dirs(base_home, &after_kill_processes, &mut after_kill_cache)?;

    report.auto_kill_ran = true;
    report.auto_prune_ran = true;
    report.remaining_stale_groups = remaining_roots.len();
    report.remaining_accounts = remaining_accounts.clone();
    report.remaining_root_pids = remaining_roots.iter().copied().collect();
    report.stale_groups_killed = report
        .stale_groups_found
        .saturating_sub(report.remaining_stale_groups);
    report.stale_processes_killed = report
        .stale_processes_found
        .saturating_sub(stale_process_count(&after_kill_processes));
    report.cleaned_accounts = initial_accounts
        .into_iter()
        .filter(|account| !remaining_accounts.iter().any(|item| item == account))
        .collect();
    report.broken_helper_dirs_pruned = pruned_dirs.len();
    report.pruned_arg0_dirs = pruned_dirs
        .into_iter()
        .map(|path| path.display().to_string())
        .collect();
    Ok(report)
}

#[cfg(target_os = "linux")]
fn collect_processes(
    account_root: &Path,
    helper_cache: &mut BTreeMap<PathBuf, HelperDirState>,
) -> Result<BTreeMap<i32, ProcessSnapshot>> {
    let proc_root = Path::new("/proc");
    let current_uid = unsafe { libc::geteuid() };
    let mut processes = BTreeMap::new();
    let Ok(entries) = fs::read_dir(proc_root) else {
        return Ok(processes);
    };

    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let pid_text = entry.file_name();
        let Some(pid) = pid_text.to_string_lossy().parse::<i32>().ok() else {
            continue;
        };
        let proc_dir = entry.path();
        let Some((ppid, uid)) = read_status(&proc_dir.join("status")) else {
            continue;
        };
        if uid != current_uid {
            continue;
        }
        let env_map = read_environ(&proc_dir.join("environ"));
        let cmdline = read_cmdline(&proc_dir);
        let account = env_map
            .get("HOME")
            .and_then(|value| account_from_home(value, account_root))
            .or_else(|| account_from_text(&cmdline, account_root))
            .unwrap_or_else(|| "global".to_string());
        let path_entries = env_map
            .get("PATH")
            .map(|value| {
                value
                    .split(':')
                    .filter(|entry| !entry.is_empty())
                    .map(PathBuf::from)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let classification = classify_path_entries(&path_entries, helper_cache);
        processes.insert(
            pid,
            ProcessSnapshot {
                pid,
                ppid,
                account,
                path_entries,
                stale: classification.has_legacy_runtime_path
                    || !classification.broken_arg0_dirs.is_empty(),
            },
        );
    }

    Ok(processes)
}

#[cfg(target_os = "linux")]
fn read_status(path: &Path) -> Option<(i32, u32)> {
    let text = fs::read_to_string(path).ok()?;
    let mut ppid = None;
    let mut uid = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("PPid:") {
            ppid = value.split_whitespace().next()?.parse::<i32>().ok();
        } else if let Some(value) = line.strip_prefix("Uid:") {
            uid = value.split_whitespace().next()?.parse::<u32>().ok();
        }
    }
    Some((ppid?, uid?))
}

#[cfg(target_os = "linux")]
fn read_environ(path: &Path) -> BTreeMap<String, String> {
    let Ok(bytes) = fs::read(path) else {
        return BTreeMap::new();
    };
    let mut env_map = BTreeMap::new();
    for chunk in bytes.split(|byte| *byte == 0) {
        if chunk.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(chunk);
        let Some((key, value)) = text.split_once('=') else {
            continue;
        };
        env_map.insert(key.to_string(), value.to_string());
    }
    env_map
}

#[cfg(target_os = "linux")]
fn read_cmdline(proc_dir: &Path) -> String {
    let cmdline_path = proc_dir.join("cmdline");
    if let Ok(bytes) = fs::read(&cmdline_path) {
        let parts = bytes
            .split(|byte| *byte == 0)
            .filter(|chunk| !chunk.is_empty())
            .map(|chunk| String::from_utf8_lossy(chunk).to_string())
            .collect::<Vec<_>>();
        if !parts.is_empty() {
            return parts.join(" ");
        }
    }
    fs::read_to_string(proc_dir.join("comm"))
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn account_from_home(value: &str, account_root: &Path) -> Option<String> {
    let home = Path::new(value);
    let relative = home.strip_prefix(account_root).ok()?;
    relative
        .components()
        .next()
        .map(|component| component.as_os_str().to_string_lossy().to_string())
        .filter(|account| !account.is_empty())
}

#[cfg(target_os = "linux")]
fn account_from_text(text: &str, account_root: &Path) -> Option<String> {
    let root = format!("{}/", account_root.display());
    let start = text.find(&root)? + root.len();
    let suffix = &text[start..];
    suffix
        .split('/')
        .next()
        .map(str::trim)
        .filter(|account| !account.is_empty())
        .map(ToOwned::to_owned)
}

#[cfg(target_os = "linux")]
fn classify_path_entries(
    path_entries: &[PathBuf],
    helper_cache: &mut BTreeMap<PathBuf, HelperDirState>,
) -> PathClassification {
    let mut classification = PathClassification {
        has_legacy_runtime_path: path_entries
            .iter()
            .any(|entry| entry.to_string_lossy().contains(LEGACY_RUNTIME_MARKER)),
        ..PathClassification::default()
    };
    for entry in path_entries {
        let Some(arg0_dir) = maybe_arg0_dir(entry) else {
            continue;
        };
        if helper_dir_state(arg0_dir.as_path(), helper_cache).is_broken() {
            classification.broken_arg0_dirs.insert(arg0_dir);
        }
    }
    classification
}

#[cfg(target_os = "linux")]
fn maybe_arg0_dir(path: &Path) -> Option<PathBuf> {
    let file_name = path.file_name()?.to_str()?;
    if !file_name.starts_with("codex-arg0") {
        return None;
    }
    let parent = path.parent()?;
    if parent.file_name().and_then(OsStr::to_str) != Some("arg0") {
        return None;
    }
    Some(path.to_path_buf())
}

#[cfg(target_os = "linux")]
fn helper_dir_state(
    dir: &Path,
    helper_cache: &mut BTreeMap<PathBuf, HelperDirState>,
) -> HelperDirState {
    if let Some(state) = helper_cache.get(dir) {
        return state.clone();
    }
    let mut broken_helpers = Vec::new();
    for helper in REQUIRED_HELPERS {
        let helper_path = dir.join(helper);
        if fs::symlink_metadata(&helper_path).is_err() || fs::canonicalize(&helper_path).is_err() {
            broken_helpers.push((*helper).to_string());
        }
    }
    let state = HelperDirState { broken_helpers };
    helper_cache.insert(dir.to_path_buf(), state.clone());
    state
}

#[cfg(target_os = "linux")]
fn stale_root_pids(processes: &BTreeMap<i32, ProcessSnapshot>) -> BTreeSet<i32> {
    let stale_pids = processes
        .values()
        .filter(|process| process.stale)
        .map(|process| process.pid)
        .collect::<BTreeSet<_>>();
    let mut roots = BTreeSet::new();
    for pid in &stale_pids {
        let mut current = *pid;
        while let Some(process) = processes.get(&current) {
            if stale_pids.contains(&process.ppid) {
                current = process.ppid;
            } else {
                break;
            }
        }
        roots.insert(current);
    }
    roots
}

#[cfg(target_os = "linux")]
fn stale_process_count(processes: &BTreeMap<i32, ProcessSnapshot>) -> usize {
    processes.values().filter(|process| process.stale).count()
}

#[cfg(target_os = "linux")]
fn accounts_for_roots(
    roots: &BTreeSet<i32>,
    processes: &BTreeMap<i32, ProcessSnapshot>,
) -> Vec<String> {
    let mut accounts = BTreeSet::new();
    for pid in roots {
        if let Some(process) = processes.get(pid) {
            accounts.insert(process.account.clone());
        }
    }
    accounts.into_iter().collect()
}

#[cfg(target_os = "linux")]
fn discover_broken_arg0_dirs(
    base_home: &Path,
    processes: &BTreeMap<i32, ProcessSnapshot>,
    helper_cache: &mut BTreeMap<PathBuf, HelperDirState>,
) -> BTreeSet<PathBuf> {
    let mut broken_dirs = BTreeSet::new();
    for process in processes.values() {
        for entry in &process.path_entries {
            let Some(arg0_dir) = maybe_arg0_dir(entry) else {
                continue;
            };
            if helper_dir_state(arg0_dir.as_path(), helper_cache).is_broken() {
                broken_dirs.insert(arg0_dir);
            }
        }
    }

    let arg0_root = base_home.join(".codex").join("tmp").join("arg0");
    let Ok(entries) = fs::read_dir(arg0_root) else {
        return broken_dirs;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        let Some(arg0_dir) = maybe_arg0_dir(&path) else {
            continue;
        };
        if helper_dir_state(arg0_dir.as_path(), helper_cache).is_broken() {
            broken_dirs.insert(arg0_dir);
        }
    }
    broken_dirs
}

#[cfg(target_os = "linux")]
fn kill_stale_groups(
    roots: &BTreeSet<i32>,
    processes: &BTreeMap<i32, ProcessSnapshot>,
    current_pid: i32,
) {
    let children = build_children_map(processes);
    for root in roots {
        if *root <= 1 {
            continue;
        }
        let subtree = subtree_pids(*root, &children);
        if subtree.contains(&current_pid) {
            continue;
        }
        send_signal(*root, libc::SIGTERM);
        wait_for_exit(&subtree, Duration::from_secs(5));
        for pid in live_pids(&subtree) {
            if pid != current_pid {
                send_signal(pid, libc::SIGKILL);
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn build_children_map(processes: &BTreeMap<i32, ProcessSnapshot>) -> BTreeMap<i32, Vec<i32>> {
    let mut children = BTreeMap::new();
    for process in processes.values() {
        children
            .entry(process.ppid)
            .or_insert_with(Vec::new)
            .push(process.pid);
    }
    children
}

#[cfg(target_os = "linux")]
fn subtree_pids(root: i32, children: &BTreeMap<i32, Vec<i32>>) -> BTreeSet<i32> {
    let mut seen = BTreeSet::new();
    let mut queue = VecDeque::from([root]);
    while let Some(pid) = queue.pop_front() {
        if !seen.insert(pid) {
            continue;
        }
        if let Some(descendants) = children.get(&pid) {
            queue.extend(descendants.iter().copied());
        }
    }
    seen
}

#[cfg(target_os = "linux")]
fn wait_for_exit(pids: &BTreeSet<i32>, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if live_pids(pids).is_empty() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(target_os = "linux")]
fn live_pids(pids: &BTreeSet<i32>) -> Vec<i32> {
    pids.iter()
        .copied()
        .filter(|pid| process_exists(*pid))
        .collect()
}

#[cfg(target_os = "linux")]
fn process_exists(pid: i32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

#[cfg(target_os = "linux")]
fn send_signal(pid: i32, signal: i32) -> bool {
    let status = unsafe { libc::kill(pid, signal) };
    if status == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(target_os = "linux")]
fn prune_broken_arg0_dirs(
    base_home: &Path,
    processes: &BTreeMap<i32, ProcessSnapshot>,
    helper_cache: &mut BTreeMap<PathBuf, HelperDirState>,
) -> Result<Vec<PathBuf>> {
    let broken_dirs = discover_broken_arg0_dirs(base_home, processes, helper_cache);
    let live_refs = referenced_arg0_dirs(processes);
    let mut pruned = Vec::new();
    for dir in broken_dirs {
        if live_refs.contains(&dir) || !dir.exists() {
            continue;
        }
        fs::remove_dir_all(&dir)?;
        pruned.push(dir);
    }
    pruned.sort();
    Ok(pruned)
}

#[cfg(target_os = "linux")]
fn referenced_arg0_dirs(processes: &BTreeMap<i32, ProcessSnapshot>) -> BTreeSet<PathBuf> {
    let mut refs = BTreeSet::new();
    for process in processes.values() {
        for entry in &process.path_entries {
            if let Some(arg0_dir) = maybe_arg0_dir(entry) {
                refs.insert(arg0_dir);
            }
        }
    }
    refs
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "cdx-wrapper-runtime-health-{label}-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn helper_dir_state_flags_missing_helper_targets() {
        use std::os::unix::fs::symlink;

        let root = unique_temp_dir("broken-helper");
        let dir = root.join("arg0").join("codex-arg0broken");
        fs::create_dir_all(&dir).unwrap();
        for helper in REQUIRED_HELPERS {
            symlink(root.join("missing").join(helper), dir.join(helper)).unwrap();
        }

        let mut cache = BTreeMap::new();
        let state = helper_dir_state(&dir, &mut cache);
        assert!(state.is_broken());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn classify_path_entries_marks_legacy_runtime_path_as_stale() {
        let path_entries = vec![PathBuf::from(
            "/usr/lib/node_modules/@openai/codex/vendor/x86_64-unknown-linux-musl/path",
        )];
        let mut cache = BTreeMap::new();
        let classification = classify_path_entries(&path_entries, &mut cache);
        assert!(classification.has_legacy_runtime_path);
    }

    #[test]
    fn account_from_home_path_extracts_account_name() {
        let account_root = Path::new("/home/fsos/.codex-accounts");
        let account = account_from_home(
            "/home/fsos/.codex-accounts/pweter-dot-aideco-at-gmail-dot-com-2",
            account_root,
        );
        assert_eq!(
            account.as_deref(),
            Some("pweter-dot-aideco-at-gmail-dot-com-2")
        );
    }
}
