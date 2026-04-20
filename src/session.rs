use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration as StdDuration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use clap::{Parser, Subcommand};
use regex::Regex;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sysinfo::{Pid, ProcessesToUpdate, System};
use toml::Value as TomlValue;
use uuid::Uuid;

use crate::default_base_home;

const STALE_PENDING_SECONDS: i64 = 30;
const MCP_STALE_SECONDS: i64 = 30 * 60;
const MCP_POST_RUN_STALE_SECONDS: i64 = 5 * 60;
const MCP_REQUIRED_STALE_SWEEPS: i64 = 2;
const MCP_JANITOR_LABEL: &str = "cdx-wrapper.mcp-janitor";
const CODEX_COMMAND_PATTERNS: &[&str] = &[
    "/bin/codex",
    "/vendor/aarch64-apple-darwin/codex/codex",
    "/vendor/x86_64-unknown-linux-musl/codex/codex",
    " codex",
    "codex-account",
];

#[derive(Parser)]
#[command(name = "codex-session")]
pub struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    LatestMarker,
    CanonicalizeRolloutPaths,
    SetPin {
        session_id: String,
        account: String,
    },
    GetPin {
        session_id: String,
    },
    PinRecent {
        account: String,
        before_marker: Option<String>,
        explicit_session_id: Option<String>,
    },
    ResolveTarget {
        target: String,
    },
    ResolvePinned {
        target: String,
    },
    SyncNames {
        #[arg(long)]
        refresh_bad: bool,
    },
    McpReport {
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = MCP_STALE_SECONDS)]
        min_age_seconds: i64,
        #[arg(long)]
        include_global: bool,
        #[arg(long)]
        all_states: bool,
        #[arg(long)]
        require_consecutive_stale: bool,
        #[arg(long, default_value = "status")]
        trigger_source: String,
    },
    McpStatus {
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = MCP_STALE_SECONDS)]
        min_age_seconds: i64,
        #[arg(long)]
        include_global: bool,
    },
    CleanupStaleMcp {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        quiet: bool,
        #[arg(long, default_value_t = MCP_STALE_SECONDS)]
        min_age_seconds: i64,
        #[arg(long)]
        include_global: bool,
        #[arg(long)]
        require_consecutive_stale: bool,
        #[arg(long, default_value = "manual")]
        trigger_source: String,
    },
    JanitorStatus {
        #[arg(long)]
        json: bool,
    },
    QueuePostRun {
        account: String,
        before_marker: Option<String>,
        explicit_session_id: Option<String>,
    },
    DrainPostRun,
}

#[derive(Clone)]
pub struct Env {
    pub base_home: PathBuf,
    pub root: PathBuf,
    pub global_codex_dir: PathBuf,
    pub global_config_file: PathBuf,
    pub global_history_file: PathBuf,
    pub global_session_index_file: PathBuf,
    pub global_state_sqlite_file: PathBuf,
    pub global_sessions_dir: PathBuf,
    pub global_log_dir: PathBuf,
    pub global_cache_dir: PathBuf,
    pub session_pins_file: PathBuf,
    pub post_run_dir: PathBuf,
    pub post_run_queue_dir: PathBuf,
    pub post_run_lock_dir: PathBuf,
    pub mcp_janitor_interval_seconds: i64,
    pub mcp_janitor_state_file: PathBuf,
    pub mcp_janitor_event_log_file: PathBuf,
    pub mcp_janitor_log_file: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct McpState {
    #[serde(default)]
    observations: BTreeMap<String, Observation>,
    #[serde(default)]
    last_unmanaged_servers: Vec<String>,
    #[serde(default)]
    last_periodic_run: String,
    #[serde(default)]
    last_cleanup_run: String,
    #[serde(default)]
    last_cleanup_trigger: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct Observation {
    server: String,
    account: String,
    pgid: i32,
    pids: Vec<i32>,
    stale_observations: i64,
    first_seen_at: String,
    last_seen_at: String,
}

#[derive(Clone, Debug, Serialize)]
struct ProcessRow {
    pid: i32,
    ppid: i32,
    pgid: i32,
    etime: String,
    age_seconds: i64,
    rss_kb: i64,
    command: String,
}

#[derive(Clone, Debug, Serialize)]
struct McpGroupSummary {
    server: String,
    pgid: i32,
    account: String,
    active: bool,
    safe_group: bool,
    age_seconds: i64,
    rss_kb: i64,
    pids: Vec<i32>,
    commands: Vec<String>,
    rows: Vec<ProcessRow>,
}

#[derive(Clone, Debug, Serialize)]
struct UnmanagedServer {
    name: String,
    command: String,
    args: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
struct JanitorStatus {
    supported: bool,
    label: String,
    installed: bool,
    loaded: bool,
    plist_path: String,
    interval_seconds: i64,
    log_path: String,
    event_log_path: String,
}

#[derive(Clone, Debug, Serialize)]
struct McpGroupRecord {
    server: String,
    server_display_name: String,
    account: String,
    scope: String,
    pgid: i32,
    pids: Vec<i32>,
    commands: Vec<String>,
    age_seconds: i64,
    etime: String,
    rss_kb: i64,
    state: String,
    reasons: Vec<String>,
    safe_group: bool,
    active: bool,
    eligible_for_cleanup: bool,
    stale_threshold_seconds: i64,
    stale_observations: i64,
    signature: String,
}

#[derive(Clone, Debug, Serialize, Default)]
struct AccountMcpSummary {
    stale: i64,
    candidate_stale: i64,
    rss_kb: i64,
}

#[derive(Clone, Debug, Serialize)]
struct McpReportSummary {
    managed_group_count: usize,
    unmanaged_server_count: usize,
    by_state: BTreeMap<String, i64>,
    accounts: BTreeMap<String, AccountMcpSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    visible_group_count: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
struct McpReport {
    generated_at: String,
    trigger_source: String,
    include_global: bool,
    min_age_seconds: i64,
    require_consecutive_stale: bool,
    managed_servers: Vec<String>,
    unmanaged_servers: Vec<UnmanagedServer>,
    groups: Vec<McpGroupRecord>,
    summary: McpReportSummary,
    janitor: JanitorStatus,
    last_periodic_run: String,
    last_cleanup_run: String,
    last_cleanup_trigger: String,
    event_log_path: String,
    state_file: String,
}

#[derive(Clone, Debug, Serialize)]
struct CleanupGroup {
    pgid: i32,
    account: String,
    server: String,
    age_seconds: i64,
    rss_kb: i64,
    pids: Vec<i32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SessionPinEntry {
    account: String,
    updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SessionIndexRow {
    id: String,
    thread_name: String,
    updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PostRunJob {
    account: String,
    before_marker: String,
    explicit_session_id: String,
    queued_at: String,
}

#[derive(Clone, Debug)]
struct LocalMcpServer {
    name: String,
    command: String,
    args: Vec<String>,
}

#[derive(Clone, Debug)]
struct ManagedServer {
    name: &'static str,
    display_name: &'static str,
    process_markers: &'static [&'static str],
    stale_seconds: i64,
    post_run_stale_seconds: i64,
}

const LOCAL_MCP_REGISTRY: &[ManagedServer] = &[ManagedServer {
    name: "morph-mcp",
    display_name: "Morph MCP",
    process_markers: &["@morphllm/morphmcp", "morph-mcp"],
    stale_seconds: MCP_STALE_SECONDS,
    post_run_stale_seconds: MCP_POST_RUN_STALE_SECONDS,
}];

pub fn run() -> Result<i32> {
    let cli = Cli::parse();
    let env = Env::load();
    match cli.command {
        Commands::LatestMarker => {
            let marker = latest_session_marker(&env.global_session_index_file)?;
            if !marker.is_empty() {
                println!("{marker}");
            }
            Ok(0)
        }
        Commands::CanonicalizeRolloutPaths => {
            canonicalize_shared_rollout_paths(&env)?;
            Ok(0)
        }
        Commands::SetPin {
            session_id,
            account,
        } => {
            set_session_pin(&env, &session_id, &account)?;
            Ok(0)
        }
        Commands::GetPin { session_id } => {
            let pin = get_session_pin(&env, &session_id)?;
            if pin.is_empty() {
                Ok(1)
            } else {
                println!("{pin}");
                Ok(0)
            }
        }
        Commands::PinRecent {
            account,
            before_marker,
            explicit_session_id,
        } => {
            pin_recent_session_for_account(
                &env,
                &account,
                before_marker.as_deref().unwrap_or_default(),
                explicit_session_id.as_deref().unwrap_or_default(),
            )?;
            Ok(0)
        }
        Commands::ResolveTarget { target } => {
            let resolved = resolve_resume_target(&env, &target)?;
            if resolved.is_empty() {
                Ok(1)
            } else {
                println!("{resolved}");
                Ok(0)
            }
        }
        Commands::ResolvePinned { target } => {
            let resolved = resolve_pinned_resume_account(&env, &target)?;
            if resolved.is_empty() {
                Ok(1)
            } else {
                println!("{resolved}");
                Ok(0)
            }
        }
        Commands::SyncNames { refresh_bad } => {
            sync_session_names(
                &env,
                if refresh_bad {
                    "refresh-bad"
                } else {
                    "missing"
                },
            )?;
            Ok(0)
        }
        Commands::McpReport {
            json,
            min_age_seconds,
            include_global,
            all_states,
            require_consecutive_stale,
            trigger_source,
        } => {
            let (mut report, _, _, _) = build_mcp_report(
                &env,
                include_global,
                Some(min_age_seconds),
                require_consecutive_stale,
                &trigger_source,
                false,
            )?;
            if !all_states {
                report.groups = status_groups_from_report(&report, include_global);
            }
            report.summary.visible_group_count = Some(report.groups.len());
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("{}", format_morph_groups(&report.groups));
            }
            Ok(0)
        }
        Commands::McpStatus {
            json,
            min_age_seconds,
            include_global,
        } => {
            let (report, _, _, _) = build_mcp_report(
                &env,
                include_global,
                Some(min_age_seconds),
                false,
                "status",
                false,
            )?;
            let groups = status_groups_from_report(&report, include_global);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "min_age_seconds": min_age_seconds,
                        "include_global": include_global,
                        "groups": groups,
                        "count": groups.len(),
                    }))?
                );
            } else {
                println!("{}", format_morph_groups(&groups));
            }
            Ok(0)
        }
        Commands::CleanupStaleMcp {
            json,
            quiet,
            min_age_seconds,
            include_global,
            require_consecutive_stale,
            trigger_source,
        } => cleanup_stale_mcp_groups(
            &env,
            min_age_seconds,
            quiet,
            json,
            include_global,
            &trigger_source,
            require_consecutive_stale,
        ),
        Commands::JanitorStatus { json } => {
            let payload = janitor_status(&env);
            if json {
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                let status = if payload.loaded {
                    "loaded"
                } else {
                    "not-loaded"
                };
                println!("{} · {}", payload.label, status);
                println!("plist: {}", payload.plist_path);
                println!("log:   {}", payload.log_path);
            }
            Ok(0)
        }
        Commands::QueuePostRun {
            account,
            before_marker,
            explicit_session_id,
        } => {
            queue_post_run(
                &env,
                &account,
                before_marker.as_deref().unwrap_or_default(),
                explicit_session_id.as_deref().unwrap_or_default(),
            )?;
            Ok(0)
        }
        Commands::DrainPostRun => {
            drain_post_run(&env)?;
            Ok(0)
        }
    }
}

impl Env {
    fn load() -> Self {
        Self::for_base_home(default_base_home())
    }

    fn for_base_home(base_home: PathBuf) -> Self {
        let root = std::env::var("CODEX_ACCOUNT_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| base_home.join(".codex-accounts"));
        let global_codex_dir = base_home.join(".codex");
        let global_log_dir = global_codex_dir.join("log");
        let global_cache_dir = global_codex_dir.join("cache");
        let post_run_dir = root.join(".post-run");
        let interval = std::env::var("CDX_MCP_JANITOR_INTERVAL_SECONDS")
            .ok()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(900);
        Self {
            global_config_file: global_codex_dir.join("config.toml"),
            global_history_file: global_codex_dir.join("history.jsonl"),
            global_session_index_file: global_codex_dir.join("session_index.jsonl"),
            global_state_sqlite_file: global_codex_dir.join("state_5.sqlite"),
            global_sessions_dir: global_codex_dir.join("sessions"),
            session_pins_file: root.join(".session-account-pins.json"),
            post_run_queue_dir: post_run_dir.join("queue"),
            post_run_lock_dir: post_run_dir.join("worker.lock"),
            mcp_janitor_state_file: global_cache_dir.join("mcp-janitor-state.json"),
            mcp_janitor_event_log_file: global_log_dir.join("mcp-janitor-events.jsonl"),
            mcp_janitor_log_file: global_log_dir.join("mcp-janitor.log"),
            base_home,
            root,
            global_codex_dir,
            global_log_dir,
            global_cache_dir,
            post_run_dir,
            mcp_janitor_interval_seconds: interval,
        }
    }
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn parse_etime_to_seconds(value: &str) -> i64 {
    let text = value.trim();
    if text.is_empty() {
        return 0;
    }
    let (days, clock) = match text.split_once('-') {
        Some((day_text, clock)) => (day_text.parse::<i64>().unwrap_or(0), clock),
        None => (0, text),
    };
    let parts: Vec<_> = clock
        .split(':')
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse::<i64>().ok())
        .collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [h, m, s] => (*h, *m, *s),
        [m, s] => (0, *m, *s),
        [s] => (0, 0, *s),
        _ => (0, 0, 0),
    };
    days * 86_400 + hours * 3_600 + minutes * 60 + seconds
}

fn read_json_value(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut file = fs::File::create(&tmp)?;
    file.write_all(serde_json::to_string_pretty(value)?.as_bytes())?;
    file.write_all(b"\n")?;
    fs::rename(tmp, path)?;
    Ok(())
}

fn append_jsonl_event<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(serde_json::to_string(value)?.as_bytes())?;
    file.write_all(b"\n")?;
    Ok(())
}

fn read_json_lines(path: &Path) -> Result<Vec<Value>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    let reader = BufReader::new(file);
    let mut rows = Vec::new();
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<Value>(&line) {
            rows.push(value);
        }
    }
    Ok(rows)
}

fn load_mcp_state(env: &Env) -> McpState {
    read_json_value(&env.mcp_janitor_state_file)
        .and_then(|value| serde_json::from_value::<McpState>(value).ok())
        .unwrap_or_default()
}

fn save_mcp_state(env: &Env, state: &McpState) -> Result<()> {
    write_json_atomic(&env.mcp_janitor_state_file, state)
}

fn launch_agent_plist_path(env: &Env) -> PathBuf {
    env.base_home
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{MCP_JANITOR_LABEL}.plist"))
}

fn local_mcp_configs(config_path: &Path) -> Vec<LocalMcpServer> {
    let text = match fs::read_to_string(config_path) {
        Ok(text) => text,
        Err(_) => return Vec::new(),
    };
    let value = match toml::from_str::<TomlValue>(&text) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    let Some(servers) = value.get("mcp_servers").and_then(TomlValue::as_table) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, entry) in servers {
        let Some(table) = entry.as_table() else {
            continue;
        };
        let Some(command) = table.get("command").and_then(TomlValue::as_str) else {
            continue;
        };
        let args = table
            .get("args")
            .and_then(TomlValue::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(TomlValue::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        out.push(LocalMcpServer {
            name: name.to_string(),
            command: command.trim().to_string(),
            args,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[cfg(unix)]
fn list_process_rows() -> Result<Vec<ProcessRow>> {
    let output = Command::new("ps")
        .args(["-axo", "pid=,ppid=,pgid=,etime=,rss=,command="])
        .output()
        .context("failed to run ps for MCP discovery")?;
    if !output.status.success() {
        return Ok(Vec::new());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let re = Regex::new(r"^\s*(\d+)\s+(\d+)\s+(\d+)\s+(\S+)\s+(\d+)\s+(.*)$")
        .expect("static ps output regex must compile");
    let mut rows = Vec::new();
    for line in text.lines() {
        let Some(caps) = re.captures(line) else {
            continue;
        };
        let pid = caps[1].parse::<i32>().unwrap_or(0);
        let ppid = caps[2].parse::<i32>().unwrap_or(0);
        let pgid = caps[3].parse::<i32>().unwrap_or(0);
        let etime = caps[4].to_string();
        let rss_kb = caps[5].parse::<i64>().unwrap_or(0);
        let command = caps[6].to_string();
        rows.push(ProcessRow {
            pid,
            ppid,
            pgid,
            age_seconds: parse_etime_to_seconds(&etime),
            etime,
            rss_kb,
            command,
        });
    }
    Ok(rows)
}

#[cfg(not(unix))]
fn list_process_rows() -> Result<Vec<ProcessRow>> {
    Ok(Vec::new())
}

fn is_codex_command(command: &str) -> bool {
    let lowered = command.to_ascii_lowercase();
    CODEX_COMMAND_PATTERNS
        .iter()
        .any(|marker| lowered.contains(&marker.to_ascii_lowercase()))
}

fn server_by_name(name: &str) -> Option<&'static ManagedServer> {
    LOCAL_MCP_REGISTRY.iter().find(|entry| entry.name == name)
}

fn server_markers(server_name: &str) -> &'static [&'static str] {
    server_by_name(server_name)
        .map(|entry| entry.process_markers)
        .unwrap_or(&[])
}

fn matches_server_command(command: &str, server_name: &str) -> bool {
    let lowered = command.to_ascii_lowercase();
    server_markers(server_name)
        .iter()
        .any(|marker| lowered.contains(&marker.to_ascii_lowercase()))
}

fn account_from_command(command: &str) -> String {
    let re =
        Regex::new(r"/\.codex-accounts/([^/]+)/").expect("static account-path regex must compile");
    re.captures(command)
        .and_then(|caps| caps.get(1).map(|part| part.as_str().to_string()))
        .unwrap_or_else(|| "global".to_string())
}

fn account_from_group(group_rows: &[ProcessRow]) -> String {
    for row in group_rows {
        let account = account_from_command(&row.command);
        if account != "global" {
            return account;
        }
    }
    "global".to_string()
}

fn has_codex_ancestor(row: &ProcessRow, rows_by_pid: &BTreeMap<i32, ProcessRow>) -> bool {
    let mut seen = BTreeSet::new();
    let mut current = Some(row.clone());
    while let Some(process) = current {
        if !seen.insert(process.pid) {
            break;
        }
        if is_codex_command(&process.command) {
            return true;
        }
        current = rows_by_pid.get(&process.ppid).cloned();
    }
    false
}

fn group_server_name(group_rows: &[ProcessRow]) -> Option<String> {
    for server in LOCAL_MCP_REGISTRY {
        if !group_rows.is_empty()
            && group_rows
                .iter()
                .all(|row| matches_server_command(&row.command, server.name))
        {
            return Some(server.name.to_string());
        }
    }
    None
}

fn is_safe_local_mcp_group(group_rows: &[ProcessRow], server_name: &str) -> bool {
    !group_rows.is_empty()
        && group_rows
            .iter()
            .all(|row| matches_server_command(&row.command, server_name))
}

fn managed_local_mcp_groups() -> Result<Vec<McpGroupSummary>> {
    let rows = list_process_rows()?;
    let rows_by_pid = rows
        .iter()
        .map(|row| (row.pid, row.clone()))
        .collect::<BTreeMap<_, _>>();
    let mut groups: BTreeMap<i32, Vec<ProcessRow>> = BTreeMap::new();
    for row in rows {
        if LOCAL_MCP_REGISTRY
            .iter()
            .any(|server| matches_server_command(&row.command, server.name))
        {
            groups.entry(row.pgid).or_default().push(row);
        }
    }

    let mut summaries = Vec::new();
    for (pgid, mut group_rows) in groups {
        group_rows.sort_by(|a, b| {
            b.age_seconds
                .cmp(&a.age_seconds)
                .then_with(|| b.pid.cmp(&a.pid))
        });
        let Some(server_name) = group_server_name(&group_rows) else {
            continue;
        };
        let account = account_from_group(&group_rows);
        let active = group_rows
            .iter()
            .any(|row| has_codex_ancestor(row, &rows_by_pid));
        let safe_group = is_safe_local_mcp_group(&group_rows, &server_name);
        summaries.push(McpGroupSummary {
            server: server_name,
            pgid,
            account,
            active,
            safe_group,
            age_seconds: group_rows
                .iter()
                .map(|row| row.age_seconds)
                .max()
                .unwrap_or(0),
            rss_kb: group_rows.iter().map(|row| row.rss_kb).sum(),
            pids: group_rows.iter().map(|row| row.pid).collect(),
            commands: group_rows
                .iter()
                .map(|row| row.command.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            rows: group_rows,
        });
    }
    Ok(summaries)
}

fn group_signature(group: &McpGroupSummary) -> String {
    let pids = group
        .pids
        .iter()
        .map(|pid| pid.to_string())
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{}::{}::{}::{}",
        group.server, group.account, group.pgid, pids
    )
}

fn default_threshold_for_group(
    group: &McpGroupSummary,
    trigger_source: &str,
    min_age_seconds: Option<i64>,
) -> i64 {
    if let Some(value) = min_age_seconds {
        return value;
    }
    let Some(server) = server_by_name(&group.server) else {
        return MCP_STALE_SECONDS;
    };
    if trigger_source == "post_run" {
        server.post_run_stale_seconds
    } else {
        server.stale_seconds
    }
}

fn janitor_status(env: &Env) -> JanitorStatus {
    let plist_path = launch_agent_plist_path(env);
    let supported = cfg!(target_os = "macos") && which::which("launchctl").is_ok();
    let loaded = if supported && plist_path.exists() {
        let domain = format!("gui/{}/{}", current_uid(), MCP_JANITOR_LABEL);
        Command::new("launchctl")
            .args(["print", &domain])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    } else {
        false
    };
    JanitorStatus {
        supported,
        label: MCP_JANITOR_LABEL.to_string(),
        installed: plist_path.exists(),
        loaded,
        plist_path: plist_path.display().to_string(),
        interval_seconds: env.mcp_janitor_interval_seconds,
        log_path: env.mcp_janitor_log_file.display().to_string(),
        event_log_path: env.mcp_janitor_event_log_file.display().to_string(),
    }
}

fn current_uid() -> u32 {
    #[cfg(unix)]
    {
        unsafe { libc::geteuid() }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

fn build_mcp_report(
    env: &Env,
    include_global: bool,
    min_age_seconds: Option<i64>,
    require_consecutive_stale: bool,
    trigger_source: &str,
    update_observations: bool,
) -> Result<(McpReport, McpState, Vec<Value>, Vec<Value>)> {
    let mut state = load_mcp_state(env);
    let previous_observations = state.observations.clone();
    let mut next_observations = BTreeMap::new();
    let mut candidate_events = Vec::new();
    let mut groups_out = Vec::new();
    let mut account_summary: BTreeMap<String, AccountMcpSummary> = BTreeMap::new();
    let mut by_state: BTreeMap<String, i64> = BTreeMap::new();

    let config_servers = local_mcp_configs(&env.global_config_file);
    let unmanaged_servers = config_servers
        .into_iter()
        .filter(|entry| server_by_name(&entry.name).is_none())
        .collect::<Vec<_>>();

    for group in managed_local_mcp_groups()? {
        let threshold_seconds =
            default_threshold_for_group(&group, trigger_source, min_age_seconds);
        let signature = group_signature(&group);
        let previous = previous_observations
            .get(&signature)
            .cloned()
            .unwrap_or_default();
        let previous_count = previous.stale_observations;
        let mut reasons = Vec::new();
        let scope = if group.account != "global" {
            "account-local".to_string()
        } else {
            "global".to_string()
        };
        let mut current_count = previous_count;

        let state_name = if !group.safe_group {
            reasons.push("mixed process group does not match one managed local MCP server".into());
            "unsafe_group".to_string()
        } else if group.active {
            reasons.push("live Codex ancestor detected".into());
            "active".to_string()
        } else if group.account == "global" && !include_global {
            reasons
                .push("global/manual process ignored unless --include-global is requested".into());
            "global_manual".to_string()
        } else {
            current_count = if update_observations {
                previous_count + 1
            } else if previous_count > 0 {
                previous_count
            } else {
                1
            };
            if group.age_seconds < threshold_seconds {
                reasons.push(format!(
                    "detached but younger than {threshold_seconds}s threshold"
                ));
                "candidate_stale".to_string()
            } else if require_consecutive_stale && current_count < MCP_REQUIRED_STALE_SWEEPS {
                reasons.push(format!(
                    "waiting for {MCP_REQUIRED_STALE_SWEEPS} consecutive stale sweeps"
                ));
                "candidate_stale".to_string()
            } else {
                reasons.push("detached and eligible for cleanup".into());
                "stale".to_string()
            }
        };

        if update_observations && matches!(state_name.as_str(), "candidate_stale" | "stale") {
            let first_seen = if previous.first_seen_at.is_empty() {
                now_iso()
            } else {
                previous.first_seen_at
            };
            next_observations.insert(
                signature.clone(),
                Observation {
                    server: group.server.clone(),
                    account: group.account.clone(),
                    pgid: group.pgid,
                    pids: group.pids.clone(),
                    stale_observations: current_count,
                    first_seen_at: first_seen.clone(),
                    last_seen_at: now_iso(),
                },
            );
            if current_count == 1 {
                candidate_events.push(json!({
                    "event": "candidate_stale_seen",
                    "timestamp": now_iso(),
                    "trigger_source": trigger_source,
                    "server": group.server,
                    "account": group.account,
                    "pgid": group.pgid,
                    "pids": group.pids,
                    "rss_kb": group.rss_kb,
                    "age_seconds": group.age_seconds,
                    "state": state_name,
                    "reasons": reasons,
                }));
            }
        }

        let eligible_for_cleanup = state_name == "stale";
        groups_out.push(McpGroupRecord {
            server: group.server.clone(),
            server_display_name: server_by_name(&group.server)
                .map(|entry| entry.display_name.to_string())
                .unwrap_or_else(|| group.server.clone()),
            account: group.account.clone(),
            scope: scope.clone(),
            pgid: group.pgid,
            pids: group.pids.clone(),
            commands: group.commands.clone(),
            age_seconds: group.age_seconds,
            etime: group
                .rows
                .first()
                .map(|row| row.etime.clone())
                .unwrap_or_default(),
            rss_kb: group.rss_kb,
            state: state_name.clone(),
            reasons: reasons.clone(),
            safe_group: group.safe_group,
            active: group.active,
            eligible_for_cleanup,
            stale_threshold_seconds: threshold_seconds,
            stale_observations: current_count,
            signature,
        });
        *by_state.entry(state_name.clone()).or_insert(0) += 1;
        if scope == "account-local" {
            let bucket = account_summary.entry(group.account.clone()).or_default();
            if state_name == "stale" {
                bucket.stale += 1;
            } else if state_name == "candidate_stale" {
                bucket.candidate_stale += 1;
            }
            bucket.rss_kb += group.rss_kb;
        }
    }

    if update_observations {
        state.observations = next_observations;
        state.last_unmanaged_servers = unmanaged_servers
            .iter()
            .map(|entry| entry.name.clone())
            .collect();
        if trigger_source == "periodic" {
            state.last_periodic_run = now_iso();
        }
    }

    let janitor = janitor_status(env);
    let report = McpReport {
        generated_at: now_iso(),
        trigger_source: trigger_source.to_string(),
        include_global,
        min_age_seconds: min_age_seconds.unwrap_or(MCP_STALE_SECONDS),
        require_consecutive_stale,
        managed_servers: LOCAL_MCP_REGISTRY
            .iter()
            .map(|entry| entry.name.to_string())
            .collect(),
        unmanaged_servers: unmanaged_servers
            .iter()
            .map(|entry| UnmanagedServer {
                name: entry.name.clone(),
                command: entry.command.clone(),
                args: entry.args.clone(),
            })
            .collect(),
        groups: groups_out,
        summary: McpReportSummary {
            managed_group_count: managed_local_mcp_groups()?.len(),
            unmanaged_server_count: unmanaged_servers.len(),
            by_state,
            accounts: account_summary,
            visible_group_count: None,
        },
        janitor,
        last_periodic_run: state.last_periodic_run.clone(),
        last_cleanup_run: state.last_cleanup_run.clone(),
        last_cleanup_trigger: state.last_cleanup_trigger.clone(),
        event_log_path: env.mcp_janitor_event_log_file.display().to_string(),
        state_file: env.mcp_janitor_state_file.display().to_string(),
    };

    let mut unmanaged_events = Vec::new();
    let mut previous_unmanaged = state.last_unmanaged_servers.clone();
    previous_unmanaged.sort();
    let mut current_unmanaged = unmanaged_servers
        .iter()
        .map(|entry| entry.name.clone())
        .collect::<Vec<_>>();
    current_unmanaged.sort();
    if current_unmanaged != previous_unmanaged {
        for entry in unmanaged_servers {
            unmanaged_events.push(json!({
                "event": "unmanaged_local_mcp_discovered",
                "timestamp": now_iso(),
                "trigger_source": trigger_source,
                "server": entry.name,
                "command": entry.command,
                "args": entry.args,
            }));
        }
    }

    Ok((report, state, candidate_events, unmanaged_events))
}

fn status_groups_from_report(report: &McpReport, include_global: bool) -> Vec<McpGroupRecord> {
    let mut states = BTreeSet::from(["candidate_stale".to_string(), "stale".to_string()]);
    if include_global {
        states.insert("global_manual".to_string());
    }
    report
        .groups
        .iter()
        .filter(|group| states.contains(&group.state))
        .cloned()
        .collect()
}

fn format_morph_groups(groups: &[impl MorphGroupView]) -> String {
    if groups.is_empty() {
        return "No candidate or stale managed local MCP groups found.".to_string();
    }
    let mut lines = vec![format!(
        "{:<12} {:<16} {:<28} {:>8} {:>7}  pids",
        "server", "state", "acct", "age", "rss_mb"
    )];
    for group in groups {
        let pids = group
            .pids()
            .iter()
            .map(|pid| pid.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let rss_mb = (group.rss_kb() as f64) / 1024.0;
        lines.push(format!(
            "{:<12.12} {:<16.16} {:<28.28} {:>8} {:>7.1}  {}",
            group.server(),
            group.state(),
            group.account(),
            group.etime(),
            rss_mb,
            pids
        ));
    }
    lines.join("\n")
}

trait MorphGroupView {
    fn server(&self) -> &str;
    fn state(&self) -> &str;
    fn account(&self) -> &str;
    fn etime(&self) -> String;
    fn rss_kb(&self) -> i64;
    fn pids(&self) -> &[i32];
}

impl MorphGroupView for McpGroupRecord {
    fn server(&self) -> &str {
        &self.server
    }
    fn state(&self) -> &str {
        &self.state
    }
    fn account(&self) -> &str {
        &self.account
    }
    fn etime(&self) -> String {
        self.etime.clone()
    }
    fn rss_kb(&self) -> i64 {
        self.rss_kb
    }
    fn pids(&self) -> &[i32] {
        &self.pids
    }
}

impl MorphGroupView for CleanupGroup {
    fn server(&self) -> &str {
        &self.server
    }
    fn state(&self) -> &str {
        "stale"
    }
    fn account(&self) -> &str {
        &self.account
    }
    fn etime(&self) -> String {
        String::new()
    }
    fn rss_kb(&self) -> i64 {
        self.rss_kb
    }
    fn pids(&self) -> &[i32] {
        &self.pids
    }
}

#[cfg(unix)]
fn terminate_process_group(pgid: i32) -> bool {
    unsafe {
        if libc::killpg(pgid, libc::SIGTERM) != 0 {
            return false;
        }
    }
    let deadline = SystemTime::now() + StdDuration::from_secs(1);
    while SystemTime::now() < deadline {
        #[allow(clippy::useless_conversion)]
        let status = unsafe { libc::killpg(pgid, 0) };
        if status != 0 {
            return true;
        }
        std::thread::sleep(StdDuration::from_millis(100));
    }
    unsafe { libc::killpg(pgid, libc::SIGKILL) == 0 }
}

#[cfg(not(unix))]
fn terminate_process_group(_pgid: i32) -> bool {
    false
}

fn cleanup_stale_mcp_groups(
    env: &Env,
    min_age_seconds: i64,
    quiet: bool,
    json_output: bool,
    include_global: bool,
    trigger_source: &str,
    require_consecutive_stale: bool,
) -> Result<i32> {
    let (report, mut state, candidate_events, unmanaged_events) = build_mcp_report(
        env,
        include_global,
        Some(min_age_seconds),
        require_consecutive_stale,
        trigger_source,
        require_consecutive_stale,
    )?;
    let groups = report
        .groups
        .iter()
        .filter(|group| group.eligible_for_cleanup)
        .cloned()
        .collect::<Vec<_>>();

    let mut cleaned = Vec::new();
    let mut failed = Vec::new();
    for group in groups {
        let ok = terminate_process_group(group.pgid);
        let target = if ok { &mut cleaned } else { &mut failed };
        target.push(CleanupGroup {
            pgid: group.pgid,
            account: group.account.clone(),
            server: group.server.clone(),
            age_seconds: group.age_seconds,
            rss_kb: group.rss_kb,
            pids: group.pids.clone(),
        });
        append_jsonl_event(
            &env.mcp_janitor_event_log_file,
            &json!({
                "event": if ok { "stale_mcp_cleaned" } else { "stale_mcp_cleanup_failed" },
                "timestamp": now_iso(),
                "trigger_source": trigger_source,
                "server": group.server,
                "account": group.account,
                "pgid": group.pgid,
                "pids": group.pids,
                "rss_kb": group.rss_kb,
                "age_seconds": group.age_seconds,
                "state": group.state,
                "reasons": group.reasons,
            }),
        )?;
    }
    for event in candidate_events {
        append_jsonl_event(&env.mcp_janitor_event_log_file, &event)?;
    }
    for event in unmanaged_events {
        append_jsonl_event(&env.mcp_janitor_event_log_file, &event)?;
    }
    append_jsonl_event(
        &env.mcp_janitor_event_log_file,
        &json!({
            "event": "janitor_run_summary",
            "timestamp": now_iso(),
            "trigger_source": trigger_source,
            "include_global": include_global,
            "require_consecutive_stale": require_consecutive_stale,
            "cleaned_count": cleaned.len(),
            "failed_count": failed.len(),
            "candidate_count": report.summary.by_state.get("candidate_stale").copied().unwrap_or(0),
            "stale_count": report.summary.by_state.get("stale").copied().unwrap_or(0),
            "unmanaged_server_count": report.summary.unmanaged_server_count,
        }),
    )?;
    state.last_cleanup_run = now_iso();
    state.last_cleanup_trigger = trigger_source.to_string();
    for group in &cleaned {
        let signature = format!(
            "{}::{}::{}::{}",
            group.server,
            group.account,
            group.pgid,
            group
                .pids
                .iter()
                .map(|pid| pid.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        state.observations.remove(&signature);
    }
    save_mcp_state(env, &state)?;

    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "trigger_source": trigger_source,
                "include_global": include_global,
                "require_consecutive_stale": require_consecutive_stale,
                "cleaned": cleaned,
                "failed": failed,
                "cleaned_count": cleaned.len(),
                "failed_count": failed.len(),
                "report_summary": report.summary,
            }))?
        );
    } else if !quiet {
        if cleaned.is_empty() {
            println!("No managed local MCP groups needed cleanup.");
        } else {
            println!(
                "Cleaned {} stale managed local MCP group(s).",
                cleaned.len()
            );
            println!("{}", format_morph_groups(&cleaned));
        }
        if !failed.is_empty() {
            println!();
            println!("Failed to clean some managed local MCP groups:");
            println!("{}", format_morph_groups(&failed));
        }
    }
    Ok(if failed.is_empty() { 0 } else { 1 })
}

fn latest_session_marker(index_path: &Path) -> Result<String> {
    if !index_path.exists() {
        return Ok(String::new());
    }
    let mut rows = Vec::new();
    for row in read_json_lines(index_path)? {
        let session_id = row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let updated_at = row
            .get("updated_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if !session_id.is_empty() && !updated_at.is_empty() {
            rows.push((updated_at, session_id));
        }
    }
    rows.sort_by(|a, b| b.cmp(a));
    Ok(rows
        .first()
        .map(|(updated_at, session_id)| format!("{session_id}\t{updated_at}"))
        .unwrap_or_default())
}

fn canonicalize_shared_rollout_paths(env: &Env) -> Result<()> {
    if !env.global_state_sqlite_file.exists() {
        return Ok(());
    }
    let mut conn = Connection::open(&env.global_state_sqlite_file)?;
    let like_pattern = format!("{}/%/.codex/sessions/%", env.root.display());
    let global_prefix = format!("{}/", env.global_sessions_dir.display());
    let mut updates = Vec::new();
    {
        let mut stmt =
            conn.prepare("SELECT id, rollout_path FROM threads WHERE rollout_path LIKE ?1")?;
        let rows = stmt.query_map([like_pattern], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (session_id, rollout_path) = row?;
            let mut new_path = None;
            if let Ok(resolved) = PathBuf::from(&rollout_path).canonicalize() {
                let resolved_str = resolved.display().to_string();
                if resolved_str.starts_with(&global_prefix) {
                    new_path = Some(resolved_str);
                }
            }
            if new_path.is_none() {
                let marker = "/.codex/sessions/";
                if let Some((_, suffix)) = rollout_path.split_once(marker) {
                    new_path = Some(env.global_sessions_dir.join(suffix).display().to_string());
                }
            }
            if let Some(candidate) = new_path
                && candidate != rollout_path
            {
                updates.push((candidate, session_id));
            }
        }
    }
    if !updates.is_empty() {
        let tx = conn.transaction()?;
        for (new_path, session_id) in updates {
            tx.execute(
                "UPDATE threads SET rollout_path = ?1 WHERE id = ?2",
                params![new_path, session_id],
            )?;
        }
        tx.commit()?;
    }
    Ok(())
}

fn read_pins(env: &Env) -> BTreeMap<String, SessionPinEntry> {
    read_json_value(&env.session_pins_file)
        .and_then(|value| serde_json::from_value::<BTreeMap<String, SessionPinEntry>>(value).ok())
        .unwrap_or_default()
}

fn set_session_pin(env: &Env, session_id: &str, account: &str) -> Result<()> {
    if session_id.is_empty() {
        return Ok(());
    }
    let mut payload = read_pins(env);
    payload.insert(
        session_id.to_string(),
        SessionPinEntry {
            account: account.to_string(),
            updated_at: now_iso(),
        },
    );
    write_json_atomic(&env.session_pins_file, &payload)
}

fn get_session_pin(env: &Env, session_id: &str) -> Result<String> {
    if session_id.is_empty() {
        return Ok(String::new());
    }
    Ok(read_pins(env)
        .get(session_id)
        .map(|entry| entry.account.clone())
        .unwrap_or_default())
}

fn pin_recent_session_for_account(
    env: &Env,
    account: &str,
    before_marker: &str,
    explicit_session_id: &str,
) -> Result<()> {
    if !explicit_session_id.is_empty() {
        return set_session_pin(env, explicit_session_id, account);
    }
    let after_marker = latest_session_marker(&env.global_session_index_file)?;
    if after_marker.is_empty() {
        return Ok(());
    }
    let (before_id, before_updated) = split_marker(before_marker);
    let (after_id, after_updated) = split_marker(&after_marker);
    let touched_id =
        if before_marker.is_empty() || after_id != before_id || after_updated != before_updated {
            after_id
        } else {
            String::new()
        };
    if !touched_id.is_empty() {
        set_session_pin(env, &touched_id, account)?;
    }
    Ok(())
}

fn split_marker(value: &str) -> (String, String) {
    match value.split_once('\t') {
        Some((id, updated)) => (id.to_string(), updated.to_string()),
        None => (String::new(), String::new()),
    }
}

fn compact(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn greeting_only_text(text: &str) -> bool {
    let lowered = compact(text).to_ascii_lowercase();
    if lowered.is_empty() {
        return false;
    }
    let stripped = lowered.trim_matches(|ch: char| " .,!?:;-)(".contains(ch));
    if !stripped.is_empty() && stripped.chars().all(|ch| ")]}>.:-_/\\|".contains(ch)) {
        return true;
    }
    matches!(
        stripped,
        "hi" | "hello"
            | "hey"
            | "yo"
            | "sup"
            | "test"
            | "ping"
            | "ok"
            | "okay"
            | "o"
            | "k"
            | "proceed"
            | "procee"
            | "yes"
            | "y"
            | "d"
            | "da"
            | ".st"
            | "st"
            | "hi :)))"
    )
}

fn clean_prompt(text: &str) -> String {
    let mut value = compact(text);
    if value.is_empty() {
        return value;
    }
    for (pattern, replacement) in [
        (r"(?i)^<turn_aborted>.*$", ""),
        (
            r"https://github\.com/([^/\s]+/[^/\s]+)/issues/(\d+)",
            "$1 issue #$2",
        ),
        (r"https://github\.com/([^/\s]+/[^/\s]+)", "$1"),
        (r"https?://\S+", ""),
        (r"[⚠️🔥😭😂🤣]+", " "),
        (
            r"(?i)\b(fucking|fking|fuckin|shit|damn|wtf|lol|lmao)\b",
            " ",
        ),
        (
            r"(?i)\b(i need u to|i need you to|can u|can you|help me to|help me|please|for me|also|just)\b",
            " ",
        ),
        (r"(?i)\bfix this(?: issue)?\b", " "),
        (r"(?i)(?:⚠\s*)?Skipped loading.*$", ""),
        (r"(?i)^(ok|okay|so|well|hey|hi|hello|yo)\b[\s,.:;-]*", ""),
    ] {
        let re = Regex::new(pattern).expect("static session-sanitizer regex must compile");
        value = re.replace_all(&value, replacement).to_string();
    }
    value = compact(&value);
    value
        .trim_matches(|ch: char| " .,!?:;-".contains(ch))
        .to_string()
}

fn format_label(text: &str, cwd: &str, session_id: &str) -> String {
    let mut value = clean_prompt(text);
    if value.is_empty() || greeting_only_text(&value) {
        return format!(
            "greeting-only · session {}",
            &session_id[..session_id.len().min(8)]
        );
    }
    let words = value.split_whitespace().take(10).collect::<Vec<_>>();
    value = words.join(" ");
    if value.chars().count() > 56 {
        value = value.chars().take(56).collect();
        value = value
            .trim_end_matches(|ch: char| " .,!?:;-".contains(ch))
            .to_string();
    }
    let base = Path::new(cwd)
        .file_name()
        .map(|part| part.to_string_lossy().to_string())
        .unwrap_or_default();
    if !base.is_empty()
        && !matches!(
            base.to_ascii_lowercase().as_str(),
            "fsos" | "users" | "tmp" | "home"
        )
        && !value
            .to_ascii_lowercase()
            .contains(&base.to_ascii_lowercase())
    {
        value = format!("{base} · {value}");
    }
    if value.chars().count() > 64 {
        value = value.chars().take(64).collect();
        value = value
            .trim_end_matches(|ch: char| " .,!?:;-".contains(ch))
            .to_string();
    }
    value
}

fn is_placeholder_name(name: &str) -> bool {
    let lowered = name.trim().to_ascii_lowercase();
    lowered.is_empty()
        || lowered.starts_with("session ")
        || lowered.starts_with("greeting-only · session ")
        || matches!(
            lowered.as_str(),
            "hi" | "hello" | "hey" | "yo" | "sup" | "test" | "ping" | "ok" | "okay" | "st" | ")))"
        )
        || lowered.len() < 3
        || lowered.starts_with("<turn_aborted>")
        || lowered.contains("# agents.md instructions")
        || lowered.contains("skipped loading")
}

fn meaningful_label(texts: &[String]) -> String {
    let mut fallback = String::new();
    for raw in texts {
        let text = clean_prompt(raw);
        if text.is_empty() {
            continue;
        }
        if text.starts_with("# AGENTS.md instructions") || text.starts_with("<environment_context>")
        {
            continue;
        }
        if fallback.is_empty() {
            fallback = text.clone();
        }
        let lowered = text.to_ascii_lowercase();
        if matches!(
            lowered.as_str(),
            "hi" | "hello" | "hey" | "yo" | "sup" | "test" | "ping" | "ok" | "okay"
        ) {
            continue;
        }
        if text.len() < 12 {
            continue;
        }
        return text
            .chars()
            .take(64)
            .collect::<String>()
            .trim_end_matches(|ch: char| " .,!?:;-".contains(ch))
            .to_string();
    }
    fallback
        .chars()
        .take(64)
        .collect::<String>()
        .trim_end_matches(|ch: char| " .,!?:;-".contains(ch))
        .to_string()
}

fn first_prompt_from_session(path: &Path) -> String {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return String::new(),
    };
    let reader = BufReader::new(file);
    let mut texts = Vec::new();
    for line in reader.lines().take(120).flatten() {
        let Ok(row) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match row.get("type").and_then(Value::as_str) {
            Some("event_msg") => {
                let payload = row.get("payload").cloned().unwrap_or(Value::Null);
                if payload.get("type").and_then(Value::as_str) == Some("user_message")
                    && let Some(text) = payload.get("message").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    texts.push(text.to_string());
                }
            }
            Some("response_item") => {
                let payload = row.get("payload").cloned().unwrap_or(Value::Null);
                if payload.get("type").and_then(Value::as_str) == Some("message")
                    && payload.get("role").and_then(Value::as_str) == Some("user")
                {
                    let mut parts = Vec::new();
                    if let Some(content) = payload.get("content").and_then(Value::as_array) {
                        for item in content {
                            if item.get("type").and_then(Value::as_str) == Some("input_text")
                                && let Some(part) = item.get("text").and_then(Value::as_str)
                                && !part.is_empty()
                            {
                                parts.push(part.to_string());
                            }
                        }
                    }
                    if !parts.is_empty() {
                        texts.push(parts.join(" "));
                    }
                }
            }
            _ => {}
        }
    }
    meaningful_label(&texts)
}

fn session_updated_at(path: &Path) -> Result<String> {
    let modified = fs::metadata(path)?.modified()?;
    let dt = DateTime::<Utc>::from(modified);
    Ok(dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

fn session_id_from_rollout(path: &Path) -> Option<String> {
    let first_line = fs::read_to_string(path)
        .ok()
        .and_then(|text| text.lines().next().map(str::to_owned))?;
    let row = serde_json::from_str::<Value>(&first_line).ok()?;
    let payload = row.get("payload")?.clone();
    let session_id = payload.get("id")?.as_str()?.trim();
    (!session_id.is_empty()).then(|| session_id.to_string())
}

fn collect_jsonl_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => continue,
            };
            if file_type.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
                out.push(path);
            }
        }
    }
    out.sort_by_key(|path| {
        fs::metadata(path)
            .and_then(|meta| meta.modified())
            .unwrap_or(UNIX_EPOCH)
    });
    Ok(())
}

fn sync_session_names(env: &Env, refresh_mode: &str) -> Result<()> {
    if !env.global_sessions_dir.exists() {
        return Ok(());
    }
    let mut existing = BTreeMap::<String, SessionIndexRow>::new();
    for row in read_json_lines(&env.global_session_index_file)? {
        if let Ok(parsed) = serde_json::from_value::<SessionIndexRow>(row)
            && !parsed.id.is_empty()
        {
            existing.insert(parsed.id.clone(), parsed);
        }
    }

    let mut history_by_session: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in read_json_lines(&env.global_history_file)? {
        let session_id = row
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let text = row
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if !session_id.is_empty() && !text.is_empty() {
            history_by_session.entry(session_id).or_default().push(text);
        }
    }

    let mut session_files = Vec::new();
    collect_jsonl_files(&env.global_sessions_dir, &mut session_files)?;
    let mut session_rows = BTreeMap::<String, SessionIndexRow>::new();
    for path in session_files {
        let first_line = fs::read_to_string(&path)
            .ok()
            .and_then(|text| text.lines().next().map(str::to_owned));
        let Some(first_line) = first_line else {
            continue;
        };
        let Ok(row) = serde_json::from_str::<Value>(&first_line) else {
            continue;
        };
        let payload = row.get("payload").cloned().unwrap_or(Value::Null);
        let session_id = payload
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let cwd = payload
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if session_id.is_empty() {
            continue;
        }
        let current_name = existing
            .get(&session_id)
            .map(|row| row.thread_name.clone())
            .unwrap_or_default();
        let keep_current_name = !current_name.is_empty()
            && (refresh_mode != "refresh-bad" || !is_placeholder_name(&current_name));
        let label = if keep_current_name {
            current_name
        } else {
            let history = history_by_session
                .get(&session_id)
                .cloned()
                .unwrap_or_default();
            let mut label = meaningful_label(&history);
            if label.is_empty() {
                label = first_prompt_from_session(&path);
            }
            label = format_label(&label, &cwd, &session_id);
            if label.is_empty() && !cwd.is_empty() && cwd != "-" {
                let base_name = Path::new(&cwd)
                    .file_name()
                    .map(|part| part.to_string_lossy().to_string())
                    .unwrap_or_default();
                if !base_name.is_empty()
                    && !matches!(
                        base_name.to_ascii_lowercase().as_str(),
                        "fsos" | "users" | "tmp" | "home"
                    )
                {
                    label = base_name.chars().take(64).collect();
                }
            }
            if label.is_empty() {
                label = format!("session {}", &session_id[..session_id.len().min(8)]);
            }
            label
        };
        session_rows.insert(
            session_id.clone(),
            SessionIndexRow {
                id: session_id,
                thread_name: label,
                updated_at: session_updated_at(&path)?,
            },
        );
    }

    let mut rows = session_rows.into_values().collect::<Vec<_>>();
    rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    let mut serialized = String::new();
    for row in &rows {
        serialized.push_str(&serde_json::to_string(row)?);
        serialized.push('\n');
    }
    let current_serialized = fs::read_to_string(&env.global_session_index_file).unwrap_or_default();
    if serialized != current_serialized {
        if let Some(parent) = env.global_session_index_file.parent() {
            fs::create_dir_all(parent)?;
        }
        crate::atomic_write::atomic_write_bytes(
            &env.global_session_index_file,
            serialized.as_bytes(),
        )?;
    }

    if env.global_state_sqlite_file.exists()
        && let Ok(conn) = Connection::open(&env.global_state_sqlite_file)
    {
        let _ = conn.busy_timeout(StdDuration::from_secs(2));
        let _ = conn.execute_batch("PRAGMA busy_timeout = 2000");
        for row in &rows {
            let _ = conn.execute(
                "UPDATE threads SET title = ?1 WHERE id = ?2 AND title != ?1",
                params![row.thread_name, row.id],
            );
        }
    }
    Ok(())
}

fn resolve_resume_target(env: &Env, target: &str) -> Result<String> {
    if target.is_empty() {
        return Ok(String::new());
    }
    let full_id = Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
        .expect("static uuid regex must compile");
    if !env.global_session_index_file.exists() {
        sync_session_names(env, "missing")?;
    }
    let mut rows = Vec::<SessionIndexRow>::new();
    if env.global_session_index_file.exists() {
        for row in read_json_lines(&env.global_session_index_file)? {
            if let Ok(parsed) = serde_json::from_value::<SessionIndexRow>(row)
                && !parsed.id.is_empty()
            {
                rows.push(parsed);
            }
        }
    }
    if full_id.is_match(target) {
        return Ok(rows
            .iter()
            .find(|row| row.id.eq_ignore_ascii_case(target))
            .map(|row| row.id.clone())
            .unwrap_or_default());
    }
    if rows.is_empty() {
        return Ok(String::new());
    }
    rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    let needle = target.to_ascii_lowercase();
    for matcher in [
        MatchMode::ExactLabel,
        MatchMode::IdPrefix,
        MatchMode::LabelPrefix,
        MatchMode::LabelContains,
    ] {
        let matches = rows
            .iter()
            .filter(|row| matcher.matches(row, &needle))
            .map(|row| row.id.clone())
            .collect::<Vec<_>>();
        let mut unique = Vec::<String>::new();
        for session_id in matches {
            if !unique.contains(&session_id) {
                unique.push(session_id);
            }
        }
        if unique.len() == 1 {
            return Ok(unique[0].clone());
        }
    }
    Ok(String::new())
}

enum MatchMode {
    ExactLabel,
    IdPrefix,
    LabelPrefix,
    LabelContains,
}

impl MatchMode {
    fn matches(&self, row: &SessionIndexRow, needle: &str) -> bool {
        match self {
            Self::ExactLabel => row.thread_name.to_ascii_lowercase() == needle,
            Self::IdPrefix => row.id.to_ascii_lowercase().starts_with(needle),
            Self::LabelPrefix => row.thread_name.to_ascii_lowercase().starts_with(needle),
            Self::LabelContains => row.thread_name.to_ascii_lowercase().contains(needle),
        }
    }
}

fn resolve_pinned_resume_account(env: &Env, target: &str) -> Result<String> {
    let resolved_session = resolve_resume_target(env, target)?;
    if resolved_session.is_empty() {
        return Ok(String::new());
    }
    let pinned = get_session_pin(env, &resolved_session)?;
    if pinned.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("{resolved_session}\t{pinned}"))
}

fn queue_has_jobs(env: &Env) -> bool {
    match fs::read_dir(&env.post_run_queue_dir) {
        Ok(entries) => entries.flatten().any(|entry| {
            entry.file_name().to_string_lossy().starts_with("job.")
                && entry.file_name().to_string_lossy().ends_with(".json")
        }),
        Err(_) => false,
    }
}

fn pid_exists(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    let mut system = System::new();
    system.refresh_processes(ProcessesToUpdate::All, true);
    system.process(Pid::from_u32(pid as u32)).is_some()
}

fn lock_is_live(env: &Env) -> bool {
    if !env.post_run_lock_dir.exists() {
        return false;
    }
    let pid_file = env.post_run_lock_dir.join("pid");
    if !pid_file.exists() {
        return true;
    }
    let text = fs::read_to_string(&pid_file).unwrap_or_default();
    let mut parts = text.split_whitespace();
    let Some(first) = parts.next() else {
        return true;
    };
    if first == "pending" {
        let started = parts
            .next()
            .and_then(|part| part.parse::<i64>().ok())
            .unwrap_or(0);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0);
        return now - started <= STALE_PENDING_SECONDS;
    }
    let pid = first.parse::<i32>().unwrap_or(0);
    pid_exists(pid)
}

fn clear_stale_lock(env: &Env) {
    if env.post_run_lock_dir.exists() && !lock_is_live(env) {
        let _ = fs::remove_dir_all(&env.post_run_lock_dir);
    }
}

fn current_exe() -> Result<PathBuf> {
    std::env::current_exe().context("failed to resolve current executable")
}

#[cfg(unix)]
fn configure_detached(command: &mut Command) {
    use std::os::unix::process::CommandExt;

    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn configure_detached(_command: &mut Command) {}

fn spawn_worker_if_needed(env: &Env) -> Result<()> {
    fs::create_dir_all(&env.post_run_queue_dir)?;
    if !queue_has_jobs(env) {
        return Ok(());
    }
    clear_stale_lock(env);
    if env.post_run_lock_dir.exists() {
        return Ok(());
    }
    fs::create_dir_all(&env.post_run_lock_dir)?;
    fs::write(
        env.post_run_lock_dir.join("pid"),
        format!(
            "pending {}\n",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0)
        ),
    )?;
    let exe = current_exe()?;
    let mut child = Command::new(exe);
    child
        .arg("drain-post-run")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    configure_detached(&mut child);
    let _ = child.spawn()?;
    Ok(())
}

fn queue_post_run(
    env: &Env,
    account: &str,
    before_marker: &str,
    explicit_session_id: &str,
) -> Result<()> {
    fs::create_dir_all(&env.post_run_queue_dir)?;
    let job = PostRunJob {
        account: account.to_string(),
        before_marker: before_marker.to_string(),
        explicit_session_id: explicit_session_id.to_string(),
        queued_at: now_iso(),
    };
    let job_path = env
        .post_run_queue_dir
        .join(format!("job.{}.json", Uuid::new_v4().simple()));
    write_json_atomic(&job_path, &job)?;
    spawn_worker_if_needed(env)
}

fn perform_post_run_batch(env: &Env, entries: &[PostRunJob]) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    sync_session_names(env, "missing")?;
    canonicalize_shared_rollout_paths(env)?;
    for entry in entries {
        if entry.account.trim().is_empty() {
            continue;
        }
        pin_recent_session_for_account(
            env,
            &entry.account,
            &entry.before_marker,
            &entry.explicit_session_id,
        )?;
    }
    let _ = cleanup_stale_mcp_groups(
        env,
        MCP_POST_RUN_STALE_SECONDS,
        true,
        false,
        false,
        "post_run",
        false,
    )?;
    Ok(())
}

fn drain_post_run(env: &Env) -> Result<()> {
    fs::create_dir_all(&env.post_run_queue_dir)?;
    fs::create_dir_all(&env.post_run_dir)?;
    clear_stale_lock(env);
    if !env.post_run_lock_dir.exists() && fs::create_dir(&env.post_run_lock_dir).is_err() {
        return Ok(());
    }
    let pid_file = env.post_run_lock_dir.join("pid");
    fs::write(&pid_file, format!("{}\n", std::process::id()))?;
    let result = (|| -> Result<()> {
        loop {
            let mut job_files = collect_job_files(&env.post_run_queue_dir)?;
            if job_files.is_empty() {
                std::thread::sleep(StdDuration::from_secs(1));
                job_files = collect_job_files(&env.post_run_queue_dir)?;
                if job_files.is_empty() {
                    break;
                }
            }
            let mut entries = Vec::new();
            for job_file in job_files {
                let entry = read_json_value(&job_file)
                    .and_then(|value| serde_json::from_value::<PostRunJob>(value).ok())
                    .unwrap_or(PostRunJob {
                        account: String::new(),
                        before_marker: String::new(),
                        explicit_session_id: String::new(),
                        queued_at: String::new(),
                    });
                let _ = fs::remove_file(&job_file);
                if !entry.account.is_empty() {
                    entries.push(entry);
                }
            }
            perform_post_run_batch(env, &entries)?;
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&env.post_run_lock_dir);
    let _ = spawn_worker_if_needed(env);
    result
}

fn collect_job_files(queue_dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = fs::read_dir(queue_dir)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| {
                    let name = name.to_string_lossy();
                    name.starts_with("job.") && name.ends_with(".json")
                })
                .unwrap_or(false)
        })
        .collect::<Vec<_>>();
    files.sort();
    Ok(files)
}

pub fn sync_global_session_names_if_needed_for_base_home(base_home: &Path) -> Result<bool> {
    let env = Env::for_base_home(base_home.to_path_buf());
    if !env.global_sessions_dir.exists() {
        return Ok(false);
    }

    let mut session_files = Vec::new();
    collect_jsonl_files(&env.global_sessions_dir, &mut session_files)?;
    if session_files.is_empty() {
        return Ok(false);
    }

    let latest_session_mtime = session_files
        .iter()
        .filter_map(|path| fs::metadata(path).ok()?.modified().ok())
        .max()
        .unwrap_or(UNIX_EPOCH);
    let latest_session_id = session_files
        .last()
        .and_then(|path| session_id_from_rollout(path));
    let index_mtime = fs::metadata(&env.global_session_index_file)
        .and_then(|meta| meta.modified())
        .unwrap_or(UNIX_EPOCH);
    let index_text = fs::read_to_string(&env.global_session_index_file).unwrap_or_default();
    let index_count = index_text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    let latest_index_id = index_text.lines().find_map(|line| {
        let row = serde_json::from_str::<SessionIndexRow>(line).ok()?;
        let session_id = row.id.trim();
        (!session_id.is_empty()).then(|| session_id.to_string())
    });

    if !env.global_session_index_file.exists()
        || latest_session_mtime > index_mtime
        || session_files.len() != index_count
        || latest_session_id != latest_index_id
    {
        sync_session_names(&env, "missing")?;
        return Ok(true);
    }

    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_env(name: &str) -> Env {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock drift")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("cdx-wrapper-session-{name}-{nonce}"));
        let global_codex_dir = base.join(".codex");
        let post_run_dir = global_codex_dir.join("post-run");
        fs::create_dir_all(&global_codex_dir).expect("create temp global codex dir");
        Env {
            base_home: base.clone(),
            root: base.join(".codex-accounts"),
            global_codex_dir: global_codex_dir.clone(),
            global_config_file: global_codex_dir.join("config.toml"),
            global_history_file: global_codex_dir.join("history.jsonl"),
            global_session_index_file: global_codex_dir.join("session_index.jsonl"),
            global_state_sqlite_file: global_codex_dir.join("state_5.sqlite"),
            global_sessions_dir: global_codex_dir.join("sessions"),
            global_log_dir: global_codex_dir.join("log"),
            global_cache_dir: global_codex_dir.join("cache"),
            session_pins_file: global_codex_dir.join(".session-account-pins.json"),
            post_run_dir: post_run_dir.clone(),
            post_run_queue_dir: post_run_dir.join("queue"),
            post_run_lock_dir: post_run_dir.join("lock"),
            mcp_janitor_interval_seconds: 900,
            mcp_janitor_state_file: global_codex_dir.join("mcp-janitor-state.json"),
            mcp_janitor_event_log_file: global_codex_dir.join("mcp-janitor-events.jsonl"),
            mcp_janitor_log_file: global_codex_dir.join("log").join("mcp-janitor.log"),
        }
    }

    #[test]
    fn parses_etime_formats() {
        assert_eq!(parse_etime_to_seconds("59"), 59);
        assert_eq!(parse_etime_to_seconds("01:02"), 62);
        assert_eq!(parse_etime_to_seconds("01:02:03"), 3723);
        assert_eq!(parse_etime_to_seconds("1-01:02:03"), 90123);
    }

    #[test]
    fn detects_placeholder_names() {
        assert!(is_placeholder_name("session abc"));
        assert!(is_placeholder_name("hi"));
        assert!(!is_placeholder_name("real repo bugfix"));
    }

    #[test]
    fn formats_greeting_only_label() {
        assert_eq!(
            format_label("hi", "/tmp/repo", "abcdef123456"),
            "greeting-only · session abcdef12"
        );
    }

    #[test]
    fn formats_unicode_label_without_panicking_on_truncate() {
        let label = format_label(
            "please fix this 😭😭😭 path issue with tiếng Việt emoji and unicode labels right now",
            "/tmp/repo",
            "abcdef123456",
        );

        assert!(!label.is_empty());
        assert!(label.contains("repo"));
    }

    #[test]
    fn sync_session_names_recovers_unicode_session_labels() {
        let env = test_env("sync-unicode-session");
        let session_dir = env.global_sessions_dir.join("2026/04/17");
        fs::create_dir_all(&session_dir).expect("create session dir");
        let session_file = session_dir
            .join("rollout-2026-04-17T01-59-45-019d97a9-dd1c-7220-b811-bfbbf6af6d85.jsonl");
        fs::write(
            &session_file,
            concat!(
                r#"{"timestamp":"2026-04-16T19:00:45.106Z","type":"session_meta","payload":{"id":"019d97a9-dd1c-7220-b811-bfbbf6af6d85","cwd":"/tmp/repo"}}
"#,
                r#"{"type":"event_msg","payload":{"type":"user_message","message":"please fix this 😭😭😭 path issue with tiếng Việt emoji and unicode labels right now"}}
"#
            ),
        )
        .expect("write session file");

        let refreshed = sync_global_session_names_if_needed_for_base_home(&env.base_home)
            .expect("sync session names");
        assert!(refreshed);

        let index = fs::read_to_string(&env.global_session_index_file).expect("read index");
        assert!(index.contains("019d97a9-dd1c-7220-b811-bfbbf6af6d85"));
    }

    #[test]
    fn resolve_resume_target_rejects_unknown_full_session_id() {
        let env = test_env("rejects-unknown-full-id");
        fs::write(
            &env.global_session_index_file,
            "{\"id\":\"019d58fc-6fef-7471-9457-3b9e840a5e08\",\"thread_name\":\"real thread\",\"updated_at\":\"2026-04-04T21:53:52Z\"}\n",
        )
        .expect("write session index");

        let resolved = resolve_resume_target(&env, "019d5925-5ee0-72d1-8562-892a8bf7682d")
            .expect("resolve target");
        assert_eq!(resolved, "");
    }

    #[test]
    fn resolve_resume_target_accepts_known_full_session_id() {
        let env = test_env("accepts-known-full-id");
        let known = "019d58fc-6fef-7471-9457-3b9e840a5e08";
        fs::write(
            &env.global_session_index_file,
            format!(
                "{{\"id\":\"{known}\",\"thread_name\":\"real thread\",\"updated_at\":\"2026-04-04T21:53:52Z\"}}\n"
            ),
        )
        .expect("write session index");

        let resolved = resolve_resume_target(&env, known).expect("resolve target");
        assert_eq!(resolved, known);
    }

    // --- clean_prompt tests ---

    #[test]
    fn clean_prompt_strips_urls() {
        let result = clean_prompt("check https://example.com/foo please");
        assert!(!result.contains("https://"));
        assert!(!result.contains("example.com"));
    }

    #[test]
    fn clean_prompt_converts_github_issue_url() {
        let result = clean_prompt("see https://github.com/owner/repo/issues/42 for details");
        assert!(result.contains("owner/repo issue #42"));
        assert!(!result.contains("https://"));
    }

    #[test]
    fn clean_prompt_converts_github_repo_url() {
        let result = clean_prompt("look at https://github.com/owner/repo stuff");
        assert!(result.contains("owner/repo"));
        assert!(!result.contains("https://"));
    }

    #[test]
    fn clean_prompt_strips_turn_aborted_marker() {
        let result = clean_prompt("<turn_aborted> some leftover text");
        assert!(result.is_empty());
    }

    #[test]
    fn clean_prompt_strips_emoji() {
        let result = clean_prompt("deploy is broken 🔥🔥🔥 help");
        assert!(!result.contains('🔥'));
    }

    #[test]
    fn clean_prompt_strips_greeting_prefix() {
        let result = clean_prompt("hey, refactor the parser");
        assert!(!result.starts_with("hey"));
        assert!(result.contains("refactor"));
    }

    #[test]
    fn clean_prompt_returns_empty_for_empty() {
        assert!(clean_prompt("").is_empty());
    }

    #[test]
    fn clean_prompt_preserves_normal_text() {
        let result = clean_prompt("refactor the parser module");
        assert_eq!(result, "refactor the parser module");
    }

    // --- greeting_only_text tests ---

    #[test]
    fn greeting_only_text_detects_common_greetings() {
        assert!(greeting_only_text("hi"));
        assert!(greeting_only_text("hello"));
        assert!(greeting_only_text("hey"));
        assert!(greeting_only_text("yo"));
        assert!(greeting_only_text("  ok  "));
    }

    #[test]
    fn greeting_only_text_rejects_non_greetings() {
        assert!(!greeting_only_text("refactor the parser"));
        assert!(!greeting_only_text("add unit tests"));
    }

    #[test]
    fn greeting_only_text_returns_false_for_empty() {
        assert!(!greeting_only_text(""));
    }

    #[test]
    fn greeting_only_text_detects_punctuation_sequences() {
        // After trim_matches strips outer punctuation, inner chars like ">>" remain
        assert!(greeting_only_text(" >> "));
        assert!(greeting_only_text("]]"));
    }

    // --- meaningful_label tests ---

    #[test]
    fn meaningful_label_returns_empty_for_empty_texts() {
        assert!(meaningful_label(&[]).is_empty());
    }

    #[test]
    fn meaningful_label_skips_greeting_only_entries() {
        let texts = vec!["hi".to_string(), "hello".to_string()];
        let label = meaningful_label(&texts);
        // Both are short greetings; fallback is cleaned first non-empty but still short
        assert!(label.is_empty() || label.len() < 12);
    }

    #[test]
    fn meaningful_label_picks_first_substantial_text() {
        let texts = vec![
            "hey".to_string(),
            "refactor the parser module in session.rs".to_string(),
        ];
        let label = meaningful_label(&texts);
        assert!(label.contains("refactor"));
    }

    // --- is_codex_command tests ---

    #[test]
    fn is_codex_command_matches_codex_paths() {
        assert!(is_codex_command("/usr/local/bin/codex --flag"));
        assert!(is_codex_command(
            "/vendor/aarch64-apple-darwin/codex/codex run"
        ));
        assert!(is_codex_command("some codex-account manager"));
    }

    #[test]
    fn is_codex_command_rejects_non_codex() {
        assert!(!is_codex_command("/usr/bin/python3 script.py"));
        assert!(!is_codex_command("node server.js"));
    }

    // --- account_from_command tests ---

    #[test]
    fn account_from_command_extracts_account() {
        let result = account_from_command("/home/user/.codex-accounts/myaccount/bin/codex");
        assert_eq!(result, "myaccount");
    }

    #[test]
    fn account_from_command_returns_global_on_no_match() {
        let result = account_from_command("/usr/bin/codex");
        assert_eq!(result, "global");
    }

    // --- matches_server_command tests ---

    #[test]
    fn matches_server_command_detects_morph_mcp() {
        assert!(matches_server_command(
            "node @morphllm/morphmcp/index.js",
            "morph-mcp"
        ));
        assert!(matches_server_command(
            "/path/to/morph-mcp serve",
            "morph-mcp"
        ));
    }

    #[test]
    fn matches_server_command_rejects_non_matching() {
        assert!(!matches_server_command("node server.js", "morph-mcp"));
        assert!(!matches_server_command("python app.py", "morph-mcp"));
    }

    // --- split_marker tests ---

    #[test]
    fn split_marker_splits_on_tab() {
        let (id, updated) = split_marker("abc123\t2026-04-01T00:00:00Z");
        assert_eq!(id, "abc123");
        assert_eq!(updated, "2026-04-01T00:00:00Z");
    }

    #[test]
    fn split_marker_returns_empty_for_no_delimiter() {
        let (id, updated) = split_marker("nope");
        assert!(id.is_empty());
        assert!(updated.is_empty());
    }

    #[test]
    fn split_marker_returns_empty_for_empty_input() {
        let (id, updated) = split_marker("");
        assert!(id.is_empty());
        assert!(updated.is_empty());
    }

    // --- session pin round-trip ---

    #[test]
    fn session_pin_round_trip() {
        let env = test_env("pin-round-trip");
        set_session_pin(&env, "sess-001", "account-a").expect("set pin");
        let result = get_session_pin(&env, "sess-001").expect("get pin");
        assert_eq!(result, "account-a");
    }

    #[test]
    fn session_pin_returns_empty_for_unknown() {
        let env = test_env("pin-unknown");
        let result = get_session_pin(&env, "nonexistent").expect("get pin");
        assert!(result.is_empty());
    }

    #[test]
    fn session_pin_skips_empty_session_id() {
        let env = test_env("pin-empty-id");
        set_session_pin(&env, "", "account-a").expect("set pin");
        let result = get_session_pin(&env, "").expect("get pin");
        assert!(result.is_empty());
    }

    // --- default_threshold_for_group ---

    #[test]
    fn default_threshold_uses_explicit_value_when_provided() {
        let group = McpGroupSummary {
            server: "morph-mcp".to_string(),
            pgid: 1,
            account: "test".to_string(),
            active: false,
            safe_group: true,
            age_seconds: 0,
            rss_kb: 0,
            pids: vec![],
            commands: vec![],
            rows: vec![],
        };
        assert_eq!(
            default_threshold_for_group(&group, "status", Some(999)),
            999
        );
    }

    #[test]
    fn default_threshold_uses_post_run_seconds_for_post_run_trigger() {
        let group = McpGroupSummary {
            server: "morph-mcp".to_string(),
            pgid: 1,
            account: "test".to_string(),
            active: false,
            safe_group: true,
            age_seconds: 0,
            rss_kb: 0,
            pids: vec![],
            commands: vec![],
            rows: vec![],
        };
        assert_eq!(
            default_threshold_for_group(&group, "post_run", None),
            MCP_POST_RUN_STALE_SECONDS
        );
    }

    #[test]
    fn default_threshold_uses_stale_seconds_for_non_post_run() {
        let group = McpGroupSummary {
            server: "morph-mcp".to_string(),
            pgid: 1,
            account: "test".to_string(),
            active: false,
            safe_group: true,
            age_seconds: 0,
            rss_kb: 0,
            pids: vec![],
            commands: vec![],
            rows: vec![],
        };
        assert_eq!(
            default_threshold_for_group(&group, "status", None),
            MCP_STALE_SECONDS
        );
    }

    #[test]
    fn default_threshold_falls_back_for_unknown_server() {
        let group = McpGroupSummary {
            server: "unknown-server".to_string(),
            pgid: 1,
            account: "test".to_string(),
            active: false,
            safe_group: true,
            age_seconds: 0,
            rss_kb: 0,
            pids: vec![],
            commands: vec![],
            rows: vec![],
        };
        assert_eq!(
            default_threshold_for_group(&group, "post_run", None),
            MCP_STALE_SECONDS
        );
    }
}
