use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, IsTerminal, Write};
use std::net::{TcpListener, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use cdx_wrapper::{
    ShellKind,
    app_server::{
        AppServerAccountSnapshot, AppServerInstanceLedger, AppServerProbeRecord,
        AppServerRateLimitSnapshot, AppServerRateWindow, AppServerThreadSummary, instance_path,
        load_instances, load_probe, now_rfc3339, probe_path, write_instance, write_probe,
    },
    codex_shell_init, default_base_home, ensure_owner_only_file, resolve_real_codex_bin,
    runtime_health::{CleanupMode, RuntimeHealthReport},
    v2::{activity, process_usage as v2_process_usage, sessions as v2_sessions},
};
use chrono::{DateTime, Local, Utc};
use clap::{CommandFactory, Parser, Subcommand};
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};
use tungstenite::accept_hdr;
use tungstenite::handshake::server::{ErrorResponse, Request as WsRequest, Response as WsResponse};
use tungstenite::http::{HeaderValue, StatusCode};
use tungstenite::{Error as WsError, Message as WsMessage};

const SCRUBBED_PROVIDER_ENV_VARS: &[&str] = &[
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "OPENAI_API_BASE",
    "OPENAI_BASE_URI",
    "OPENAI_ORGANIZATION",
    "OPENAI_ORG_ID",
    "OPENAI_PROJECT",
];
const PRESERVE_PROVIDER_ENV_FLAG: &str = "CDX_PRESERVE_PROVIDER_ENV";

#[derive(Parser, Debug)]
#[command(name = "codex-account")]
#[command(
    about = "Codex multi-account wrapper",
    disable_help_subcommand = true,
    allow_external_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    ShellInit {
        shell: String,
    },
    Install {
        #[arg(long)]
        shell: Option<String>,
        #[arg(long = "bin-dir")]
        bin_dir: Option<PathBuf>,
        #[arg(long)]
        profile: Option<PathBuf>,
        #[arg(long = "no-profile")]
        no_profile: bool,
    },
    Uninstall {
        #[arg(long)]
        shell: Option<String>,
        #[arg(long = "bin-dir")]
        bin_dir: Option<PathBuf>,
        #[arg(long)]
        profile: Option<PathBuf>,
        #[arg(long = "no-profile")]
        no_profile: bool,
    },
    List {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        all: bool,
    },
    Resolve {
        account: String,
    },
    Active,
    Use {
        account: String,
    },
    Touched,
    Last,
    Panel,
    Doctor {
        #[arg(long)]
        json: bool,
    },
    Audit,
    Quota {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    Usage {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    McpStatus {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    Cleanup {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    #[command(hide = true)]
    RuntimeCleanup {
        #[arg(long)]
        quiet: bool,
    },
    SyncSessionNames {
        #[arg(long)]
        refresh_bad: bool,
    },
    Favorite {
        account: String,
        mode: Option<String>,
    },
    Rename {
        account: String,
        new_label: String,
    },
    Note {
        account: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        text: Vec<OsString>,
    },
    Status {
        account: String,
    },
    Pick {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    RepickResume {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    SmartResume {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    Resume {
        account: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    Sessions {
        account: Option<String>,
    },
    Login {
        #[arg(long)]
        browser: bool,
        #[arg(long)]
        device: bool,
        account: Option<String>,
    },
    #[command(hide = true)]
    AppServerProbe {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        force: bool,
        #[arg(long, default_value_t = 90)]
        max_age_secs: u64,
        accounts: Vec<String>,
    },
    #[command(hide = true)]
    AppServerDiscover {
        #[arg(long)]
        json: bool,
    },
    AppServerUsage {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        include_discovered: bool,
        #[arg(long)]
        managed_only: bool,
        #[arg(long)]
        active_only: bool,
        accounts: Vec<String>,
    },
    Shell {
        account: String,
    },
    Clone {
        account: String,
        new_label: String,
    },
    Export {
        scope: String,
        archive: Option<String>,
    },
    Import {
        #[arg(long)]
        force: bool,
        archive: String,
    },
    ImportCliproxy {
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
        #[arg(long = "account")]
        account_filters: Vec<String>,
    },
    Remove {
        #[arg(long)]
        force: bool,
        account: String,
    },
    Logout {
        #[arg(long)]
        force: bool,
        account: String,
    },
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

#[derive(Clone, Debug)]
struct Env {
    base_home: PathBuf,
    root: PathBuf,
    global_codex_dir: PathBuf,
    global_config_file: PathBuf,
    global_agents_file: PathBuf,
    global_history_file: PathBuf,
    global_session_index_file: PathBuf,
    global_state_sqlite_file: PathBuf,
    global_sessions_dir: PathBuf,
    global_log_dir: PathBuf,
    global_shell_snapshots_dir: PathBuf,
    global_sqlite_dir: PathBuf,
    global_cache_dir: PathBuf,
    global_tmp_dir: PathBuf,
    active_account_file: PathBuf,
    legacy_last_account_file: PathBuf,
    touched_account_file: PathBuf,
}

#[derive(Clone, Debug, Default)]
struct InstallArgs {
    shell: Option<String>,
    bin_dir: Option<PathBuf>,
    profile: Option<PathBuf>,
    no_profile: bool,
}

#[derive(Clone, Debug)]
struct InstallTarget {
    shell: ShellKind,
    bin_dir: PathBuf,
    profile: Option<PathBuf>,
}

#[derive(Clone, Copy)]
enum FrontdoorBinary {
    CodexAccount,
    CodexAuth,
}

struct SimpleFrontdoorShim {
    name: &'static str,
    binary: FrontdoorBinary,
    pre_args: &'static [&'static str],
}

const SIMPLE_FRONTDOOR_SHIMS: &[SimpleFrontdoorShim] = &[
    SimpleFrontdoorShim {
        name: "cdxaccount",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &[],
    },
    SimpleFrontdoorShim {
        name: "cdxauthbin",
        binary: FrontdoorBinary::CodexAuth,
        pre_args: &[],
    },
    SimpleFrontdoorShim {
        name: "cdxstatus",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["status"],
    },
    SimpleFrontdoorShim {
        name: "cdxquota",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["quota"],
    },
    SimpleFrontdoorShim {
        name: "cdxauth",
        binary: FrontdoorBinary::CodexAuth,
        pre_args: &[],
    },
    SimpleFrontdoorShim {
        name: "cdxmirror",
        binary: FrontdoorBinary::CodexAuth,
        pre_args: &["mirror-base"],
    },
    SimpleFrontdoorShim {
        name: "cdxhot",
        binary: FrontdoorBinary::CodexAuth,
        pre_args: &["hot"],
    },
    SimpleFrontdoorShim {
        name: "cdxowner",
        binary: FrontdoorBinary::CodexAuth,
        pre_args: &["owner"],
    },
    SimpleFrontdoorShim {
        name: "cdxbootstrap",
        binary: FrontdoorBinary::CodexAuth,
        pre_args: &["bootstrap-import"],
    },
    SimpleFrontdoorShim {
        name: "cdxq",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["quota"],
    },
    SimpleFrontdoorShim {
        name: "cdxusage",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["usage"],
    },
    SimpleFrontdoorShim {
        name: "cdxu",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["usage"],
    },
    SimpleFrontdoorShim {
        name: "cdxlive",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["usage", "--live"],
    },
    SimpleFrontdoorShim {
        name: "aiusage",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["usage"],
    },
    SimpleFrontdoorShim {
        name: "aiu",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["usage", "--live"],
    },
    SimpleFrontdoorShim {
        name: "cdxlogin",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["login"],
    },
    SimpleFrontdoorShim {
        name: "cdxshell",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["shell"],
    },
    SimpleFrontdoorShim {
        name: "cdxsessions",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["sessions"],
    },
    SimpleFrontdoorShim {
        name: "cdxdoctor",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["doctor"],
    },
    SimpleFrontdoorShim {
        name: "cdxactive",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["active"],
    },
    SimpleFrontdoorShim {
        name: "cdxuse",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["use"],
    },
    SimpleFrontdoorShim {
        name: "cdxtouched",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["touched"],
    },
    SimpleFrontdoorShim {
        name: "cdxaudit",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["audit"],
    },
    SimpleFrontdoorShim {
        name: "cdxpanel",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["panel"],
    },
    SimpleFrontdoorShim {
        name: "cdxfav",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["favorite"],
    },
    SimpleFrontdoorShim {
        name: "cdxclone",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["clone"],
    },
    SimpleFrontdoorShim {
        name: "cdxexport",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["export"],
    },
    SimpleFrontdoorShim {
        name: "cdximport",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["import"],
    },
    SimpleFrontdoorShim {
        name: "cdxremove",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["remove"],
    },
    SimpleFrontdoorShim {
        name: "cdxlast",
        binary: FrontdoorBinary::CodexAccount,
        pre_args: &["last"],
    },
];

const SPECIAL_FRONTDOOR_SHIMS: &[&str] = &["cdxresume", "cdxp"];

#[derive(Clone, Debug)]
enum AppServerWsAuth {
    CapabilityToken { token: String },
}

#[derive(Clone, Debug)]
struct AppServerWsBridgeConfig {
    listen_url: String,
    bind_target: String,
    auth: AppServerWsAuth,
}

#[derive(Clone, Debug, Default)]
struct Metadata {
    label: String,
    email: String,
    account_id: String,
    auth_source: String,
    imported_from: String,
    identity_key: String,
    workspace_key: String,
    workspace_title: String,
    lane_key: String,
    lane_source: String,
    lane_last_confirmed_at: String,
    entitlements: Vec<MetadataEntitlement>,
    last_known_plan_tier: String,
    note: String,
    favorite: bool,
    last_used_machine: String,
    last_used_at: String,
    last_known_plan_type: String,
    last_plan_seen_at: String,
    free_plan_since: String,
    route_blocked_reason: String,
}

#[derive(Clone, Debug, Default)]
struct MetadataEntitlement {
    entitlement_key: String,
    lane_key: String,
    workspace_key: String,
    workspace_title: String,
    lane_source: String,
    lane_last_confirmed_at: String,
    last_known_plan_type: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct AuthSummaryPayload {
    accounts: Vec<AuthSummaryRow>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct AuthSummaryRow {
    account: String,
    status: Option<String>,
    lineage_risk: String,
    owner_machine: String,
    fresh_here: bool,
    hot: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct CliproxyCodexExport {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    id_token: String,
    #[serde(default)]
    account_id: String,
    #[serde(default)]
    auth_mode: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    last_refresh: String,
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    source: String,
    #[serde(default)]
    source_account: String,
    #[serde(default)]
    source_path: String,
    #[serde(default)]
    identity_key: String,
    #[serde(default)]
    lane_key: String,
    #[serde(default)]
    lane_source: String,
    #[serde(default)]
    lane_last_confirmed_at: String,
    #[serde(default)]
    last_known_plan_tier: String,
    #[serde(default)]
    last_known_plan_type: String,
    #[serde(default)]
    token_plan_hint: String,
    #[serde(default)]
    captured_at: String,
    #[serde(default)]
    name: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum CliproxyImportDisposition {
    New,
    Managed,
    Conflict,
    Stale,
}

#[derive(Clone, Debug, Serialize)]
struct CliproxyImportRow {
    file: String,
    source_account: String,
    email: String,
    disposition: CliproxyImportDisposition,
    existing_account: Option<String>,
    imported_account: Option<String>,
    reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct WorkspaceHint {
    key: String,
    title: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct QuotaPrewarmState {
    started_at: String,
    #[serde(default)]
    pid: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct RuntimeCleanupState {
    started_at: String,
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default)]
    trigger_source: String,
}

type SmartResumeCandidate = (String, i32, i64, i64, i64, i64, i32, String);

#[derive(Clone, Debug, Default, Deserialize)]
struct McpReportPayload {
    summary: McpSummary,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct McpSummary {
    #[serde(default)]
    accounts: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize)]
struct AccountRecord {
    account: String,
    label: String,
    email: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    auth_source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    identity_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    workspace_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    workspace_title: String,
    #[serde(default)]
    proven_lane: bool,
    note: String,
    favorite: bool,
    active: bool,
    touched: bool,
    sessions: usize,
    last_session: String,
    sessions_are_shared: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    last_known_plan_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    free_plan_since: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    route_blocked_reason: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    quota_state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    quota_5h: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    quota_7d: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    quota_5h_reset: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    quota_7d_reset: String,
    #[serde(default)]
    app_server_live_sockets: u64,
    #[serde(default)]
    app_server_listeners: u64,
    #[serde(default)]
    app_server_managed_instances: u64,
    #[serde(default)]
    app_server_stdio_instances: u64,
    #[serde(default)]
    app_server_ws_instances: u64,
    #[serde(default)]
    app_server_unmanaged_total: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    app_server_summary: String,
    #[serde(default)]
    recent_hot_activity: u64,
    #[serde(default)]
    recent_warm_activity: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    recent_activity_summary: String,
    #[serde(default)]
    active_hot_sessions: u64,
    #[serde(default)]
    active_warm_sessions: u64,
    #[serde(default)]
    pinned_sessions: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    session_pressure_summary: String,
    #[serde(default)]
    live_codex_processes: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    process_pressure_summary: String,
    #[serde(default)]
    combined_pressure_score: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    combined_pressure_summary: String,
    #[serde(default)]
    routing_learned_score: i64,
    #[serde(default)]
    routing_launch_count: u64,
    #[serde(default)]
    routing_success_count: u64,
    #[serde(default)]
    routing_failure_count: u64,
    routing_last_selected_at: String,
    routing_last_success_at: String,
    routing_last_failure_at: String,
    #[serde(default)]
    routing_live_pressure_score: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    routing_score_summary: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct CliproxyUsageSnapshot {
    #[serde(default)]
    _snapshot_at: String,
    #[serde(default)]
    accounts: Vec<CliproxyUsageAccount>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct CliproxyUsageAccount {
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    identity: String,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    _account_id: String,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    email: String,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    label: String,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    source_account: String,
    #[serde(default, deserialize_with = "deserialize_string_or_default")]
    _expired: String,
    #[serde(default, deserialize_with = "deserialize_cliproxy_quota_or_default")]
    quota: CliproxyUsageQuota,
    #[serde(
        default,
        rename = "planType",
        deserialize_with = "deserialize_string_or_default"
    )]
    plan_type: String,
    #[serde(
        default,
        rename = "planTier",
        deserialize_with = "deserialize_string_or_default"
    )]
    plan_tier: String,
    #[serde(default)]
    alerts: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct CliproxyUsageQuota {
    #[serde(default)]
    allowed: Option<bool>,
    #[serde(default)]
    limit_reached: Option<bool>,
    #[serde(default)]
    plan_type: Option<String>,
    #[serde(default)]
    plan_tier: Option<String>,
    #[serde(default)]
    primary_window: Option<CliproxyUsageWindow>,
    #[serde(default)]
    secondary_window: Option<CliproxyUsageWindow>,
}

fn deserialize_cliproxy_quota_or_default<'de, D>(
    deserializer: D,
) -> std::result::Result<CliproxyUsageQuota, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<CliproxyUsageQuota>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_string_or_default<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Debug, Default, Deserialize)]
struct CliproxyUsageWindow {
    #[serde(default)]
    remaining_percent: Option<i64>,
    #[serde(default)]
    _reset_at: String,
}

#[derive(Clone, Debug)]
struct ResolvedAccountMeta {
    account: String,
    metadata: Metadata,
}

#[derive(Clone, Debug)]
struct PickerRow {
    account: String,
    acct: String,
    email: String,
    tag: String,
    state: String,
    five: String,
    seven: String,
    detail: String,
    favorite: bool,
    five_remaining: i64,
    seven_remaining: i64,
    state_rank: i32,
    evidence_rank: i32,
    learned_score: i64,
    live_pressure_score: i64,
    lane_key: String,
    identity_key: String,
    multi_lane_identity: bool,
    proxy_only: bool,
    smart_resume_eligible: bool,
}

#[derive(Clone, Debug)]
struct PickerState {
    sessions_hint: String,
    quota_fresh: bool,
    free_hidden: usize,
    rows: Vec<PickerRow>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct RoutingMemory {
    #[serde(default)]
    accounts: std::collections::BTreeMap<String, RoutingAccountMemory>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct RoutingAccountMemory {
    #[serde(default)]
    launch_count: u64,
    #[serde(default)]
    success_count: u64,
    #[serde(default)]
    failure_count: u64,
    #[serde(default)]
    trust_score_milli: i64,
    #[serde(default)]
    last_selected_at: String,
    #[serde(default)]
    last_success_at: String,
    #[serde(default)]
    last_failure_at: String,
}

const SOURCE_BLOCK_START: &str = "# >>> cdx-wrapper >>>";
const SOURCE_BLOCK_END: &str = "# <<< cdx-wrapper <<<";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("Error: {err:#}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let env = Env::new()?;
    maybe_auto_import_cliproxy(&env, cli.command.as_ref())?;
    match cli.command {
        Some(Commands::ShellInit { shell }) => {
            let shell = ShellKind::parse(&shell)?;
            print!("{}", codex_shell_init(shell));
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Install {
            shell,
            bin_dir,
            profile,
            no_profile,
        }) => {
            install(
                &env,
                &InstallArgs {
                    shell,
                    bin_dir,
                    profile,
                    no_profile,
                },
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Uninstall {
            shell,
            bin_dir,
            profile,
            no_profile,
        }) => {
            uninstall(
                &env,
                &InstallArgs {
                    shell,
                    bin_dir,
                    profile,
                    no_profile,
                },
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::List { json, all }) => {
            if json {
                let rows = if all {
                    account_records_all(&env)?
                } else {
                    account_records(&env)?
                };
                println!("{}", serde_json::to_string_pretty(&rows)?);
            } else {
                print_account_list(&env, all)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Resolve { account }) => {
            println!("{}", resolve_account(&env, &account)?);
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Active) => {
            let account =
                active_account(&env).ok_or_else(|| anyhow!("no active account recorded yet"))?;
            println!("{account}");
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Use { account }) => {
            let resolved = resolve_account(&env, &account)?;
            set_marker(&env.active_account_file, &resolved)?;
            set_marker(&env.touched_account_file, &resolved)?;
            mark_account_used(&env, &resolved)?;
            println!("Active account set to: {}", display_name(&env, &resolved)?);
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Touched) => {
            let account =
                touched_account(&env).ok_or_else(|| anyhow!("no touched account recorded yet"))?;
            println!("{account}");
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Last) => {
            let account =
                active_account(&env).ok_or_else(|| anyhow!("no last account recorded yet"))?;
            println!("{account}");
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Panel) => {
            let _ = maybe_start_quota_prewarm(&env);
            run_panel(&env)
        }
        Some(Commands::Doctor { json }) => {
            if json {
                println!("{}", serde_json::to_string_pretty(&doctor_json(&env)?)?);
            } else {
                run_doctor_text(&env)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Audit) => {
            run_audit(&env)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Quota { args }) => run_quota(&env, args),
        Some(Commands::Usage { args }) => run_usage(&env, args),
        Some(Commands::McpStatus { args }) => run_session_passthrough(&env, "mcp-status", args),
        Some(Commands::Cleanup { args }) => run_cleanup(&env, args),
        Some(Commands::RuntimeCleanup { quiet }) => {
            run_runtime_cleanup(&env, quiet)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::SyncSessionNames { refresh_bad }) => {
            let mut args = Vec::new();
            if refresh_bad {
                args.push(OsString::from("--refresh-bad"));
            }
            run_session_passthrough(&env, "sync-names", args)
        }
        Some(Commands::Favorite { account, mode }) => {
            set_favorite(&env, &account, mode.as_deref().unwrap_or("toggle"))?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Rename { account, new_label }) => {
            set_label(&env, &account, &new_label)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Note { account, text }) => {
            set_note(&env, &account, join_args(&text))?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Status { account }) => run_status(&env, &account),
        Some(Commands::Pick { args }) => run_pick(&env, args),
        Some(Commands::RepickResume { args }) => run_repick_resume(&env, args),
        Some(Commands::SmartResume { args }) => run_smart_resume(&env, args),
        Some(Commands::Resume { account, args }) => run_resume(&env, &account, args),
        Some(Commands::Sessions { account }) => run_sessions(&env, account.as_deref()),
        Some(Commands::Login {
            browser,
            device,
            account,
        }) => {
            let mut args = vec![OsString::from("login")];
            if browser {
                args.push(OsString::from("--browser"));
            }
            if device {
                args.push(OsString::from("--device"));
            }
            if let Some(account) = account {
                args.push(OsString::from(account));
            }
            let status = fallback_to_legacy(&env, args)?;
            if status == ExitCode::SUCCESS {
                let probe_target = reconcile_login_account(&env)?
                    .or_else(|| active_account(&env))
                    .or_else(|| touched_account(&env));
                if let Some(probe_target) = probe_target {
                    let _ = mark_account_fresh_login(&env, &probe_target);
                    let _ = refresh_app_server_probe(&env, &probe_target);
                }
            }
            Ok(status)
        }
        Some(Commands::AppServerProbe {
            all,
            json,
            force,
            max_age_secs,
            accounts,
        }) => run_app_server_probe_command(&env, all, json, force, max_age_secs, accounts),
        Some(Commands::AppServerDiscover { json }) => run_app_server_discover_command(&env, json),
        Some(Commands::AppServerUsage {
            all,
            json,
            include_discovered,
            managed_only,
            active_only,
            accounts,
        }) => run_app_server_usage_command(
            &env,
            all,
            json,
            include_discovered,
            managed_only,
            active_only,
            accounts,
        ),
        Some(Commands::Shell { account }) => run_shell(&env, &account),
        Some(Commands::Clone { account, new_label }) => fallback_to_legacy(
            &env,
            vec![
                OsString::from("clone"),
                OsString::from(account),
                OsString::from(new_label),
            ],
        ),
        Some(Commands::Export { scope, archive }) => {
            let mut args = vec![OsString::from("export"), OsString::from(scope)];
            if let Some(archive) = archive {
                args.push(OsString::from(archive));
            }
            fallback_to_legacy(&env, args)
        }
        Some(Commands::Import { force, archive }) => {
            let mut args = vec![OsString::from("import")];
            if force {
                args.push(OsString::from("--force"));
            }
            args.push(OsString::from(archive));
            fallback_to_legacy(&env, args)
        }
        Some(Commands::ImportCliproxy {
            apply,
            json,
            account_filters,
        }) => run_import_cliproxy(&env, apply, json, account_filters),
        Some(Commands::Remove { force, account }) => {
            let mut args = vec![OsString::from("remove")];
            if force {
                args.push(OsString::from("--force"));
            }
            args.push(OsString::from(account));
            fallback_to_legacy(&env, args)
        }
        Some(Commands::Logout { force, account }) => {
            let mut args = vec![OsString::from("logout")];
            if force {
                args.push(OsString::from("--force"));
            }
            args.push(OsString::from(account));
            fallback_to_legacy(&env, args)
        }
        Some(Commands::External(args)) => {
            if let Some(first) = args.first() {
                let first = first.to_string_lossy().to_string();
                if first == "app-server" {
                    let account = active_account(&env)
                        .ok_or_else(|| anyhow!("no active account recorded yet"))?;
                    return run_codex_command(&env, &account, None, true, &args);
                }
                if !first.starts_with('-') && resolve_account(&env, &first).is_ok() {
                    return run_codex_command(&env, &first, None, true, &args[1..]);
                }
            }
            fallback_to_legacy(&env, args)
        }
        None => {
            let mut cmd = Cli::command();
            cmd.print_help()?;
            println!();
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn cliproxy_auto_import_enabled() -> bool {
    env::var("CODEX_AUTO_IMPORT_CLIPROXY")
        .ok()
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(true)
}

fn should_auto_import_cliproxy(command: Option<&Commands>) -> bool {
    if !cliproxy_auto_import_enabled() {
        return false;
    }
    !matches!(
        command,
        Some(Commands::ShellInit { .. })
            | Some(Commands::Install { .. })
            | Some(Commands::Uninstall { .. })
            | Some(Commands::Login { .. })
            | Some(Commands::RuntimeCleanup { .. })
            | Some(Commands::ImportCliproxy { .. })
            | Some(Commands::AppServerProbe { .. })
            | Some(Commands::AppServerDiscover { .. })
            | Some(Commands::AppServerUsage { .. })
    )
}

fn maybe_auto_import_cliproxy(env: &Env, command: Option<&Commands>) -> Result<()> {
    if !should_auto_import_cliproxy(command) {
        return Ok(());
    }
    if cliproxy_auth_dir().is_none() && cli_proxy_api_auth_dir().is_none() {
        return Ok(());
    }
    auto_import_cliproxy_new_accounts(env, Vec::new())?;
    materialize_cliproxy_lane_roots(env)?;
    Ok(())
}

impl Env {
    fn new() -> Result<Self> {
        let base_home = default_base_home();
        let root = env::var("CODEX_ACCOUNT_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| base_home.join(".codex-accounts"));
        let global_codex_dir = base_home.join(".codex");
        Ok(Self {
            base_home,
            root: root.clone(),
            global_codex_dir: global_codex_dir.clone(),
            global_config_file: global_codex_dir.join("config.toml"),
            global_agents_file: global_codex_dir.join("AGENTS.md"),
            global_history_file: global_codex_dir.join("history.jsonl"),
            global_session_index_file: global_codex_dir.join("session_index.jsonl"),
            global_state_sqlite_file: global_codex_dir.join("state_5.sqlite"),
            global_sessions_dir: global_codex_dir.join("sessions"),
            global_log_dir: global_codex_dir.join("log"),
            global_shell_snapshots_dir: global_codex_dir.join("shell_snapshots"),
            global_sqlite_dir: global_codex_dir.join("sqlite"),
            global_cache_dir: global_codex_dir.join("cache"),
            global_tmp_dir: global_codex_dir.join("tmp"),
            active_account_file: root.join(".active_account"),
            legacy_last_account_file: root.join(".last_account"),
            touched_account_file: root.join(".touched_account"),
        })
    }

    fn account_home(&self, account: &str) -> PathBuf {
        self.root.join(account)
    }

    fn auth_file(&self, account: &str) -> PathBuf {
        self.account_home(account).join(".codex").join("auth.json")
    }

    fn metadata_file(&self, account: &str) -> PathBuf {
        self.account_home(account).join(".codex-account.json")
    }

    fn codex_dir(&self, account: &str) -> PathBuf {
        self.account_home(account).join(".codex")
    }
}

fn read_marker(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn active_account(env: &Env) -> Option<String> {
    read_marker(&env.active_account_file).or_else(|| read_marker(&env.legacy_last_account_file))
}

fn touched_account(env: &Env) -> Option<String> {
    read_marker(&env.touched_account_file)
}

fn set_marker(path: &Path, value: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, format!("{value}\n"))?;
    Ok(())
}

fn current_machine() -> String {
    env::var("CDX_MACHINE_ID")
        .ok()
        .or_else(|| {
            hostname::get()
                .ok()
                .and_then(|name| name.into_string().ok())
        })
        .unwrap_or_else(|| "unknown-machine".to_string())
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

fn read_metadata(path: &Path) -> Metadata {
    let Ok(contents) = fs::read_to_string(path) else {
        return Metadata::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&contents) else {
        return Metadata::default();
    };
    let mut metadata = Metadata {
        label: value
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        email: value
            .get("email")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        account_id: value
            .get("account_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        auth_source: value
            .get("auth_source")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        imported_from: value
            .get("imported_from")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        identity_key: value
            .get("identity_key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        workspace_key: value
            .get("workspace_key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        workspace_title: value
            .get("workspace_title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        lane_key: value
            .get("lane_key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        lane_source: value
            .get("lane_source")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        lane_last_confirmed_at: value
            .get("lane_last_confirmed_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        entitlements: read_metadata_entitlements(&value),
        last_known_plan_tier: value
            .get("last_known_plan_tier")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        note: value
            .get("note")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        favorite: value
            .get("favorite")
            .and_then(Value::as_str)
            .map(|value| {
                matches!(
                    value.to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .unwrap_or(false),
        last_used_machine: value
            .get("last_used_machine")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        last_used_at: value
            .get("last_used_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        last_known_plan_type: value
            .get("last_known_plan_type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        last_plan_seen_at: value
            .get("last_plan_seen_at")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        free_plan_since: value
            .get("free_plan_since")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        route_blocked_reason: value
            .get("route_blocked_reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    };
    metadata.entitlements = normalized_metadata_entitlements(&metadata);
    metadata
}

fn read_metadata_entitlements(value: &Value) -> Vec<MetadataEntitlement> {
    value
        .get("entitlements")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let object = item.as_object()?;
            let lane_key = normalize_lane_key(
                object
                    .get("lane_key")
                    .and_then(Value::as_str)
                    .or_else(|| object.get("entitlement_key").and_then(Value::as_str))
                    .unwrap_or_default(),
            );
            if lane_key == "unknown"
                && object
                    .get("last_known_plan_type")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .is_empty()
            {
                return None;
            }
            Some(MetadataEntitlement {
                entitlement_key: object
                    .get("entitlement_key")
                    .and_then(Value::as_str)
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| lane_key.clone()),
                lane_key,
                workspace_key: object
                    .get("workspace_key")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                workspace_title: object
                    .get("workspace_title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                lane_source: object
                    .get("lane_source")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                lane_last_confirmed_at: object
                    .get("lane_last_confirmed_at")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                last_known_plan_type: object
                    .get("last_known_plan_type")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
        })
        .collect()
}

fn write_metadata(path: &Path, metadata: &Metadata) -> Result<()> {
    let mut root = if path.exists() {
        serde_json::from_str::<Value>(&fs::read_to_string(path).unwrap_or_default())
            .unwrap_or(Value::Object(Default::default()))
    } else {
        Value::Object(Default::default())
    };
    let object = root
        .as_object_mut()
        .ok_or_else(|| anyhow!("metadata file is not a JSON object: {}", path.display()))?;
    let entitlements = normalized_metadata_entitlements(metadata);
    object.insert("label".to_string(), Value::String(metadata.label.clone()));
    object.insert("email".to_string(), Value::String(metadata.email.clone()));
    upsert_metadata_string(object, "account_id", &metadata.account_id);
    upsert_metadata_string(object, "auth_source", &metadata.auth_source);
    upsert_metadata_string(object, "imported_from", &metadata.imported_from);
    upsert_metadata_string(object, "identity_key", &metadata.identity_key);
    upsert_metadata_string(object, "workspace_key", &metadata.workspace_key);
    upsert_metadata_string(object, "workspace_title", &metadata.workspace_title);
    upsert_metadata_string(object, "lane_key", &metadata.lane_key);
    upsert_metadata_string(object, "lane_source", &metadata.lane_source);
    upsert_metadata_string(
        object,
        "lane_last_confirmed_at",
        &metadata.lane_last_confirmed_at,
    );
    upsert_metadata_string(
        object,
        "last_known_plan_tier",
        &metadata.last_known_plan_tier,
    );
    object.insert(
        "entitlements".to_string(),
        Value::Array(
            entitlements
                .iter()
                .map(|entitlement| {
                    json!({
                        "entitlement_key": entitlement.entitlement_key,
                        "lane_key": entitlement.lane_key,
                        "workspace_key": entitlement.workspace_key,
                        "workspace_title": entitlement.workspace_title,
                        "lane_source": entitlement.lane_source,
                        "lane_last_confirmed_at": entitlement.lane_last_confirmed_at,
                        "last_known_plan_type": entitlement.last_known_plan_type,
                    })
                })
                .collect(),
        ),
    );
    object.insert("note".to_string(), Value::String(metadata.note.clone()));
    object.insert(
        "favorite".to_string(),
        Value::String(if metadata.favorite { "yes" } else { "" }.to_string()),
    );
    object.insert(
        "last_used_machine".to_string(),
        Value::String(metadata.last_used_machine.clone()),
    );
    object.insert(
        "last_used_at".to_string(),
        Value::String(metadata.last_used_at.clone()),
    );
    if !metadata.last_known_plan_type.is_empty() {
        object.insert(
            "last_known_plan_type".to_string(),
            Value::String(metadata.last_known_plan_type.clone()),
        );
    }
    if !metadata.last_plan_seen_at.is_empty() {
        object.insert(
            "last_plan_seen_at".to_string(),
            Value::String(metadata.last_plan_seen_at.clone()),
        );
    }
    upsert_metadata_string(object, "free_plan_since", &metadata.free_plan_since);
    upsert_metadata_string(
        object,
        "route_blocked_reason",
        &metadata.route_blocked_reason,
    );
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, format!("{}\n", serde_json::to_string_pretty(&root)?))?;
    Ok(())
}

fn upsert_metadata_string(object: &mut Map<String, Value>, key: &str, value: &str) {
    if value.trim().is_empty() {
        object.remove(key);
    } else {
        object.insert(key.to_string(), Value::String(value.to_string()));
    }
}

#[allow(clippy::if_same_then_else)]
fn normalize_lane_key(value: &str) -> String {
    let raw = value.trim().to_ascii_lowercase();
    if raw.contains("business") {
        "business".to_string()
    } else if raw.contains("team") {
        "team".to_string()
    } else if raw == "pro"
        || raw.contains(" pro")
        || raw.starts_with("pro-")
        || raw.ends_with("-pro")
    {
        "plus".to_string()
    } else if raw.contains("plus") {
        "plus".to_string()
    } else if raw.contains("free") {
        "free".to_string()
    } else {
        "unknown".to_string()
    }
}

fn normalized_metadata_entitlements(meta: &Metadata) -> Vec<MetadataEntitlement> {
    let mut by_key = std::collections::BTreeMap::<String, MetadataEntitlement>::new();
    for entitlement in &meta.entitlements {
        let lane_key = normalize_lane_key(&entitlement.lane_key);
        let entitlement_key = if entitlement.entitlement_key.trim().is_empty() {
            lane_key.clone()
        } else {
            entitlement.entitlement_key.trim().to_string()
        };
        if lane_key == "unknown"
            && entitlement.last_known_plan_type.trim().is_empty()
            && entitlement.lane_last_confirmed_at.trim().is_empty()
        {
            continue;
        }
        by_key.insert(
            entitlement_key.clone(),
            MetadataEntitlement {
                entitlement_key,
                lane_key,
                workspace_key: entitlement.workspace_key.trim().to_string(),
                workspace_title: entitlement.workspace_title.trim().to_string(),
                lane_source: entitlement.lane_source.trim().to_string(),
                lane_last_confirmed_at: entitlement.lane_last_confirmed_at.trim().to_string(),
                last_known_plan_type: entitlement.last_known_plan_type.trim().to_string(),
            },
        );
    }
    let bootstrap_lane = if !meta.lane_key.trim().is_empty() {
        normalize_lane_key(&meta.lane_key)
    } else if !meta.last_known_plan_tier.trim().is_empty() {
        normalize_lane_key(&meta.last_known_plan_tier)
    } else if !meta.last_known_plan_type.trim().is_empty() {
        normalize_lane_key(&meta.last_known_plan_type)
    } else {
        "unknown".to_string()
    };
    if bootstrap_lane != "unknown"
        || !meta.last_known_plan_type.trim().is_empty()
        || !meta.lane_last_confirmed_at.trim().is_empty()
    {
        by_key
            .entry(bootstrap_lane.clone())
            .or_insert_with(|| MetadataEntitlement {
                entitlement_key: bootstrap_lane.clone(),
                lane_key: bootstrap_lane,
                workspace_key: meta.workspace_key.trim().to_string(),
                workspace_title: meta.workspace_title.trim().to_string(),
                lane_source: meta.lane_source.trim().to_string(),
                lane_last_confirmed_at: meta.lane_last_confirmed_at.trim().to_string(),
                last_known_plan_type: meta.last_known_plan_type.trim().to_string(),
            });
    }
    by_key.into_values().collect()
}

fn upsert_metadata_entitlement(
    meta: &mut Metadata,
    lane_key: &str,
    workspace: &WorkspaceHint,
    lane_source: &str,
    lane_last_confirmed_at: &str,
    last_known_plan_type: &str,
) {
    let normalized_lane = normalize_lane_key(lane_key);
    let mut entitlements = normalized_metadata_entitlements(meta);
    if let Some(existing) = entitlements.iter_mut().find(|entitlement| {
        entitlement.entitlement_key == normalized_lane && entitlement.workspace_key == workspace.key
    }) {
        existing.lane_key = normalized_lane.clone();
        if !workspace.key.trim().is_empty() {
            existing.workspace_key = workspace.key.trim().to_string();
        }
        if !workspace.title.trim().is_empty() {
            existing.workspace_title = workspace.title.trim().to_string();
        }
        if !lane_source.trim().is_empty() {
            existing.lane_source = lane_source.trim().to_string();
        }
        if !lane_last_confirmed_at.trim().is_empty() {
            existing.lane_last_confirmed_at = lane_last_confirmed_at.trim().to_string();
        }
        if !last_known_plan_type.trim().is_empty() {
            existing.last_known_plan_type = last_known_plan_type.trim().to_string();
        }
    } else {
        entitlements.push(MetadataEntitlement {
            entitlement_key: normalized_lane.clone(),
            lane_key: normalized_lane,
            workspace_key: workspace.key.trim().to_string(),
            workspace_title: workspace.title.trim().to_string(),
            lane_source: lane_source.trim().to_string(),
            lane_last_confirmed_at: lane_last_confirmed_at.trim().to_string(),
            last_known_plan_type: last_known_plan_type.trim().to_string(),
        });
    }
    meta.entitlements = entitlements;
}

fn metadata_workspace_key(meta: &Metadata) -> String {
    meta.workspace_key.trim().to_string()
}

fn metadata_workspace_title(meta: &Metadata) -> String {
    meta.workspace_title.trim().to_string()
}

fn metadata_is_imported(meta: &Metadata) -> bool {
    !meta.imported_from.trim().is_empty()
        || matches!(
            meta.auth_source.trim().to_ascii_lowercase().as_str(),
            "cliproxy_import" | "bootstrap_import"
        )
}

fn metadata_identity_strength(meta: &Metadata) -> i32 {
    let identity = meta.identity_key.trim();
    if identity.is_empty() {
        0
    } else if identity.starts_with("email:") {
        1
    } else {
        2
    }
}

fn metadata_auth_source_rank(meta: &Metadata) -> i32 {
    match meta.auth_source.trim().to_ascii_lowercase().as_str() {
        "fresh_login" | "native_login" => 4,
        "cliproxy_import" | "bootstrap_import" => 0,
        _ => 2,
    }
}

fn metadata_identity_key(meta: &Metadata) -> String {
    if !meta.identity_key.trim().is_empty() {
        meta.identity_key.trim().to_string()
    } else if !meta.account_id.trim().is_empty() {
        format!("account:{}", meta.account_id.trim())
    } else if !meta.email.trim().is_empty() {
        format!("email:{}", meta.email.trim().to_ascii_lowercase())
    } else {
        String::new()
    }
}

fn metadata_lane_key(meta: &Metadata) -> String {
    let explicit_lane = normalize_lane_key(&meta.lane_key);
    if !meta.lane_key.trim().is_empty() && explicit_lane != "unknown" {
        explicit_lane
    } else if let Some(entitlement) =
        normalized_metadata_entitlements(meta)
            .into_iter()
            .max_by(|left, right| {
                metadata_entitlement_rank(left).cmp(&metadata_entitlement_rank(right))
            })
    {
        entitlement.lane_key
    } else if !meta.last_known_plan_tier.trim().is_empty() {
        normalize_lane_key(&meta.last_known_plan_tier)
    } else if !meta.last_known_plan_type.trim().is_empty() {
        normalize_lane_key(&meta.last_known_plan_type)
    } else {
        "unknown".to_string()
    }
}

fn metadata_entitlement_rank(entitlement: &MetadataEntitlement) -> (i32, i32, i32, &str, &str) {
    let lane_rank = match entitlement.lane_key.as_str() {
        "business" => 6,
        "team" => 5,
        "plus" => 4,
        "pro" => 3,
        "free" => 2,
        "unknown" => 1,
        _ => 0,
    };
    let workspace_rank = (!entitlement.workspace_key.trim().is_empty()) as i32;
    let source_rank = match entitlement.lane_source.trim() {
        "app_server" => 4,
        "cliproxy_snapshot" => 3,
        "cliproxy_lane_import" => 2,
        "quota_cache" => 1,
        _ => 0,
    };
    (
        lane_rank,
        workspace_rank,
        source_rank,
        entitlement.lane_last_confirmed_at.as_str(),
        entitlement.entitlement_key.as_str(),
    )
}

fn lane_is_paid(lane_key: &str) -> bool {
    matches!(
        normalize_lane_key(lane_key).as_str(),
        "business" | "team" | "plus" | "pro"
    )
}

fn lane_source_is_authoritative_paid(source: &str) -> bool {
    matches!(source.trim(), "app_server" | "auth_claim")
}

fn metadata_has_newer_paid_authority(meta: &Metadata, quota_verified_at: Option<&str>) -> bool {
    let quota_verified_at = quota_verified_at.and_then(parse_rfc3339_utc);

    let mut paid_authority_times = Vec::new();
    if lane_is_paid(&meta.last_known_plan_type)
        && lane_source_is_authoritative_paid(&meta.lane_source)
    {
        if let Some(verified_at) = parse_rfc3339_utc(&meta.last_plan_seen_at)
            .or_else(|| parse_rfc3339_utc(&meta.lane_last_confirmed_at))
        {
            paid_authority_times.push(verified_at);
        }
    }
    for entitlement in normalized_metadata_entitlements(meta) {
        if lane_is_paid(&entitlement.lane_key)
            && lane_source_is_authoritative_paid(&entitlement.lane_source)
            && let Some(verified_at) = parse_rfc3339_utc(&entitlement.lane_last_confirmed_at)
        {
            paid_authority_times.push(verified_at);
        }
    }

    if paid_authority_times.is_empty() {
        return false;
    }

    match quota_verified_at {
        Some(quota_verified_at) => paid_authority_times
            .into_iter()
            .any(|verified_at| verified_at >= quota_verified_at),
        None => true,
    }
}

fn metadata_record_key(meta: &Metadata) -> String {
    let identity_key = metadata_identity_key(meta);
    let workspace_key = metadata_workspace_key(meta);
    let lane_key = metadata_lane_key(meta);
    if identity_key.is_empty() {
        String::new()
    } else if workspace_key.is_empty() {
        format!("{identity_key}::{lane_key}")
    } else {
        format!("{identity_key}::{workspace_key}::{lane_key}")
    }
}

fn account_is_lane_shadow(account: &str) -> bool {
    account.contains("--")
}

fn metadata_lane_authority_rank(meta: &Metadata) -> i32 {
    let explicit_lane = normalize_lane_key(&meta.lane_key);
    if !meta.lane_key.trim().is_empty() && explicit_lane != "unknown" {
        3
    } else if normalized_metadata_entitlements(meta)
        .iter()
        .any(|entitlement| entitlement.lane_key != "unknown")
    {
        2
    } else if !meta.last_known_plan_tier.trim().is_empty()
        || !meta.last_known_plan_type.trim().is_empty()
    {
        1
    } else {
        0
    }
}

fn should_inherit_sibling_scope(lane_key: &str, scoped_sibling_count: usize) -> bool {
    lane_key == "plus" || scoped_sibling_count == 1
}

fn canonical_lane_sibling(env: &Env, account: &str, meta: &Metadata) -> Option<Metadata> {
    let email = meta.email.trim().to_ascii_lowercase();
    let lane_key = metadata_lane_key(meta);
    if email.is_empty() || lane_key.is_empty() || lane_key == "unknown" {
        return None;
    }

    let mut siblings = list_accounts(env)
        .ok()?
        .into_iter()
        .filter(|candidate| candidate != account)
        .filter_map(|candidate| {
            let sibling = read_metadata(&env.metadata_file(&candidate));
            (sibling.email.trim().eq_ignore_ascii_case(&email)
                && metadata_lane_key(&sibling) == lane_key)
                .then_some(sibling)
        })
        .collect::<Vec<_>>();

    if siblings.is_empty() {
        return None;
    }

    let scoped_sibling_count = siblings
        .iter()
        .filter(|sibling| !sibling.workspace_key.trim().is_empty())
        .count();
    if !should_inherit_sibling_scope(&lane_key, scoped_sibling_count) {
        return None;
    }

    siblings.sort_by(|left, right| {
        (
            !left.workspace_key.trim().is_empty(),
            metadata_identity_strength(left),
            metadata_is_imported(left),
            metadata_auth_source_rank(left),
            left.last_plan_seen_at.as_str(),
            left.lane_last_confirmed_at.as_str(),
            left.last_used_at.as_str(),
        )
            .cmp(&(
                !right.workspace_key.trim().is_empty(),
                metadata_identity_strength(right),
                metadata_is_imported(right),
                metadata_auth_source_rank(right),
                right.last_plan_seen_at.as_str(),
                right.lane_last_confirmed_at.as_str(),
                right.last_used_at.as_str(),
            ))
    });
    siblings.pop()
}

fn inherit_canonical_lane_metadata(env: &Env, account: &str, next: &mut Metadata) {
    let lane_key = metadata_lane_key(next);
    let Some(sibling) = canonical_lane_sibling(env, account, next) else {
        return;
    };

    if (next.identity_key.trim().is_empty() || next.identity_key.trim().starts_with("email:"))
        && !sibling.identity_key.trim().is_empty()
    {
        next.identity_key = sibling.identity_key.trim().to_string();
    }
    if next.workspace_key.trim().is_empty() && !sibling.workspace_key.trim().is_empty() {
        next.workspace_key = sibling.workspace_key.trim().to_string();
        next.workspace_title = sibling.workspace_title.trim().to_string();
    }
    if next.label.trim().is_empty() && !sibling.label.trim().is_empty() {
        next.label = sibling.label.trim().to_string();
    }

    if !next.workspace_key.trim().is_empty() && !lane_key.is_empty() && lane_key != "unknown" {
        let workspace = WorkspaceHint {
            key: next.workspace_key.clone(),
            title: next.workspace_title.clone(),
        };
        let lane_source = if next.lane_source.trim().is_empty() {
            "canonical_sibling".to_string()
        } else {
            next.lane_source.clone()
        };
        let confirmed_at = if next.lane_last_confirmed_at.trim().is_empty() {
            next.last_plan_seen_at.clone()
        } else {
            next.lane_last_confirmed_at.clone()
        };
        let plan_type = if next.last_known_plan_type.trim().is_empty() {
            lane_key.clone()
        } else {
            next.last_known_plan_type.clone()
        };
        upsert_metadata_entitlement(
            next,
            &lane_key,
            &workspace,
            &lane_source,
            &confirmed_at,
            &plan_type,
        );
    }
}

fn choose_visible_account_meta(group: Vec<ResolvedAccountMeta>) -> ResolvedAccountMeta {
    group
        .into_iter()
        .max_by(|left, right| {
            (
                metadata_auth_source_rank(&left.metadata),
                metadata_lane_authority_rank(&left.metadata),
                !account_is_lane_shadow(&left.account),
                !left.metadata.email.trim().is_empty(),
                !left.metadata.last_used_at.trim().is_empty(),
                left.metadata.lane_last_confirmed_at.as_str(),
                left.metadata.last_plan_seen_at.as_str(),
                left.metadata.last_used_at.as_str(),
                std::cmp::Reverse(left.account.len()),
                std::cmp::Reverse(left.account.as_str()),
            )
                .cmp(&(
                    metadata_auth_source_rank(&right.metadata),
                    metadata_lane_authority_rank(&right.metadata),
                    !account_is_lane_shadow(&right.account),
                    !right.metadata.email.trim().is_empty(),
                    !right.metadata.last_used_at.trim().is_empty(),
                    right.metadata.lane_last_confirmed_at.as_str(),
                    right.metadata.last_plan_seen_at.as_str(),
                    right.metadata.last_used_at.as_str(),
                    std::cmp::Reverse(right.account.len()),
                    std::cmp::Reverse(right.account.as_str()),
                ))
        })
        .expect("visible account group should not be empty")
}

fn dedupe_visible_account_metas(rows: Vec<ResolvedAccountMeta>) -> Vec<ResolvedAccountMeta> {
    let mut grouped = std::collections::BTreeMap::<String, Vec<ResolvedAccountMeta>>::new();
    let mut visible = Vec::new();

    for row in rows {
        let key = metadata_record_key(&row.metadata);
        if key.is_empty() {
            visible.push(row);
        } else {
            grouped.entry(key).or_default().push(row);
        }
    }

    visible.extend(grouped.into_values().map(choose_visible_account_meta));
    visible.sort_by(|left, right| left.account.cmp(&right.account));
    prune_unscoped_visible_accounts(visible)
}

fn update_metadata_map<F>(path: &Path, apply: F) -> Result<()>
where
    F: FnOnce(&mut Map<String, Value>),
{
    let mut root = if path.exists() {
        serde_json::from_str::<Value>(&fs::read_to_string(path).unwrap_or_default())
            .unwrap_or(Value::Object(Default::default()))
    } else {
        Value::Object(Default::default())
    };
    let object = root
        .as_object_mut()
        .ok_or_else(|| anyhow!("metadata file is not a JSON object: {}", path.display()))?;
    apply(object);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, format!("{}\n", serde_json::to_string_pretty(&root)?))?;
    Ok(())
}

fn set_metadata_value(env: &Env, account: &str, field: &str, value: Value) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    let path = env.metadata_file(&resolved);
    update_metadata_map(&path, |object| {
        object.insert(field.to_string(), value);
    })?;
    set_marker(&env.touched_account_file, &resolved)?;
    Ok(())
}

fn mark_account_used(env: &Env, account: &str) -> Result<()> {
    let path = env.metadata_file(account);
    let mut metadata = read_metadata(&path);
    if metadata.label.is_empty() {
        metadata.label = account.to_string();
    }
    metadata.last_used_machine = current_machine();
    metadata.last_used_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    write_metadata(&path, &metadata)
}

fn mark_account_fresh_login(env: &Env, account: &str) -> Result<()> {
    let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let machine = current_machine();
    update_metadata_map(&env.metadata_file(account), |object| {
        object.insert(
            "auth_source".to_string(),
            Value::String("fresh_login".to_string()),
        );
        object.remove("imported_from");
        object.remove("imported_at");
        object.remove("import_source");
        object.remove("import_source_path");
        object.remove("source_account");
        object.insert(
            "last_login_machine".to_string(),
            Value::String(machine.clone()),
        );
        object.insert("last_login_at".to_string(), Value::String(now.clone()));
    })
}

#[derive(Clone, Debug, Default)]
struct SharedAuthLoginIdentity {
    email: String,
    lane_key: String,
    identity_key: String,
    workspace_key: String,
}

fn shared_auth_login_identity(env: &Env) -> Result<Option<SharedAuthLoginIdentity>> {
    let shared_auth_file = env.global_codex_dir.join("auth.json");
    if !shared_auth_file.exists() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(&fs::read_to_string(&shared_auth_file)?)
        .with_context(|| format!("failed to parse {}", shared_auth_file.display()))?;
    let token = value
        .get("tokens")
        .and_then(|tokens| tokens.get("id_token"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut email = String::new();
    let mut lane_key = String::new();
    let mut identity_key = String::new();
    let mut workspace_key = String::new();
    if let Some(payload) = token.split('.').nth(1) {
        let mut padded = payload.to_string();
        while padded.len() % 4 != 0 {
            padded.push('=');
        }
        if let Ok(decoded) = base64::engine::general_purpose::URL_SAFE.decode(padded.as_bytes())
            && let Ok(claims) = serde_json::from_slice::<Value>(&decoded)
        {
            email = claims
                .get("email")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if let Some(auth) = claims
                .get("https://api.openai.com/auth")
                .and_then(Value::as_object)
            {
                if let Some(user_id) = auth
                    .get("chatgpt_user_id")
                    .or_else(|| auth.get("chatgpt_account_user_id"))
                    .or_else(|| auth.get("user_id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    identity_key = format!("user:{user_id}");
                }
                lane_key = auth
                    .get("chatgpt_plan_type")
                    .and_then(Value::as_str)
                    .map(normalize_lane_key)
                    .unwrap_or_default();
                if let Some(orgs) = auth.get("organizations").and_then(Value::as_array) {
                    let selected = orgs
                        .iter()
                        .find(|org| org.get("is_default").and_then(Value::as_bool) == Some(true))
                        .or_else(|| orgs.first());
                    if let Some(selected) = selected {
                        let org_id = selected
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or_default();
                        let org_title = selected
                            .get("title")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or_default();
                        workspace_key = if !org_id.is_empty() {
                            format!("org:{org_id}")
                        } else if !org_title.is_empty() {
                            format!("org-title:{}", org_title.to_ascii_lowercase())
                        } else {
                            String::new()
                        };
                    }
                }
            }
        }
    }
    if email.is_empty() {
        return Ok(None);
    }
    if identity_key.is_empty() {
        identity_key = format!("email:{email}");
    }
    Ok(Some(SharedAuthLoginIdentity {
        email,
        lane_key,
        identity_key,
        workspace_key,
    }))
}

fn reconcile_login_account(env: &Env) -> Result<Option<String>> {
    let Some(login) = shared_auth_login_identity(env)? else {
        return Ok(None);
    };
    let mut matches = list_accounts(env)?
        .into_iter()
        .filter_map(|account| {
            let metadata = read_metadata(&env.metadata_file(&account));
            let email = metadata.email.trim().to_ascii_lowercase();
            if email != login.email {
                return None;
            }
            Some((account, metadata))
        })
        .collect::<Vec<_>>();
    if login.lane_key == "free" {
        matches.retain(|(_, metadata)| metadata_lane_key(metadata) == "free");
    }
    if matches.is_empty() {
        return Ok(None);
    }
    matches.sort_by(|left, right| {
        let left_lane = normalize_lane_key(&left.1.lane_key);
        let right_lane = normalize_lane_key(&right.1.lane_key);
        let left_identity = metadata_identity_key(&left.1);
        let right_identity = metadata_identity_key(&right.1);
        let left_workspace = metadata_workspace_key(&left.1);
        let right_workspace = metadata_workspace_key(&right.1);
        (
            !login.identity_key.is_empty() && left_identity == login.identity_key,
            !login.workspace_key.is_empty() && left_workspace == login.workspace_key,
            !login.lane_key.is_empty() && left_lane == login.lane_key,
            metadata_auth_source_rank(&left.1),
            metadata_lane_authority_rank(&left.1),
            !metadata_is_imported(&left.1),
            !left.1.workspace_key.trim().is_empty(),
            left.1.lane_last_confirmed_at.as_str(),
            left.0.as_str(),
        )
            .cmp(&(
                !login.identity_key.is_empty() && right_identity == login.identity_key,
                !login.workspace_key.is_empty() && right_workspace == login.workspace_key,
                !login.lane_key.is_empty() && right_lane == login.lane_key,
                metadata_auth_source_rank(&right.1),
                metadata_lane_authority_rank(&right.1),
                !metadata_is_imported(&right.1),
                !right.1.workspace_key.trim().is_empty(),
                right.1.lane_last_confirmed_at.as_str(),
                right.0.as_str(),
            ))
    });
    let chosen = matches
        .into_iter()
        .last()
        .map(|(account, _)| account)
        .expect("non-empty matches");
    set_marker(&env.active_account_file, &chosen)?;
    set_marker(&env.legacy_last_account_file, &chosen)?;
    set_marker(&env.touched_account_file, &chosen)?;
    Ok(Some(chosen))
}

fn list_accounts(env: &Env) -> Result<Vec<String>> {
    if !env.root.exists() {
        return Ok(Vec::new());
    }
    let mut accounts = Vec::new();
    for entry in fs::read_dir(&env.root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(".pending.") {
            continue;
        }
        if env.auth_file(&name).exists() {
            accounts.push(name);
        }
    }
    accounts.sort();
    Ok(accounts)
}

fn physical_account_metas(env: &Env) -> Result<Vec<ResolvedAccountMeta>> {
    let mut rows = Vec::new();
    for account in list_accounts(env)? {
        let mut metadata = read_metadata(&env.metadata_file(&account));
        inherit_canonical_lane_metadata(env, &account, &mut metadata);
        rows.push(ResolvedAccountMeta { metadata, account });
    }
    Ok(rows)
}

fn resolved_account_metas(env: &Env) -> Result<Vec<ResolvedAccountMeta>> {
    Ok(dedupe_visible_account_metas(physical_account_metas(env)?))
}

fn visible_account_names(env: &Env) -> Result<Vec<String>> {
    Ok(resolved_account_metas(env)?
        .into_iter()
        .map(|row| row.account)
        .collect())
}

fn rendered_display_name(
    account: &str,
    meta: &Metadata,
    all_accounts: &[ResolvedAccountMeta],
) -> String {
    let base = if meta.label.trim().is_empty() {
        account.to_string()
    } else {
        meta.label.clone()
    };
    let identity_key = metadata_identity_key(meta);
    if identity_key.is_empty() {
        return base;
    }
    let lane_key = metadata_lane_key(meta);
    let same_identity = all_accounts
        .iter()
        .filter(|row| metadata_identity_key(&row.metadata) == identity_key)
        .collect::<Vec<_>>();
    let multi_lane = same_identity
        .iter()
        .map(|row| metadata_lane_key(&row.metadata))
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        > 1;
    let same_lane_workspace_count = same_identity
        .iter()
        .filter(|row| metadata_lane_key(&row.metadata) == lane_key)
        .map(|row| metadata_workspace_key(&row.metadata))
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    if same_lane_workspace_count > 1 {
        let workspace = metadata_workspace_title(meta);
        if workspace.is_empty() {
            format!("{base} [{lane_key}]")
        } else {
            format!("{base} [{lane_key} @ {workspace}]")
        }
    } else if multi_lane {
        format!("{base} [{lane_key}]")
    } else {
        base
    }
}

fn resolve_saved_account(env: &Env, query: &str) -> Result<String> {
    let physical_accounts = physical_account_metas(env)?;
    if let Some(exact) = physical_accounts.iter().find(|row| row.account == query) {
        return Ok(exact.account.clone());
    }
    let accounts = dedupe_visible_account_metas(physical_accounts);

    let mut candidates = Vec::new();
    for row in &accounts {
        let rendered = rendered_display_name(&row.account, &row.metadata, &accounts);
        if rendered == query {
            return Ok(row.account.clone());
        }
        if (!row.metadata.label.is_empty() && row.metadata.label == query)
            || (!row.metadata.email.is_empty() && row.metadata.email == query)
        {
            candidates.push(row.account.clone());
        }
    }

    match candidates.len() {
        0 => bail!("unknown account: {query}"),
        1 => Ok(candidates.remove(0)),
        _ => {
            let mut labels = candidates
                .iter()
                .map(|account| {
                    let meta = accounts
                        .iter()
                        .find(|row| &row.account == account)
                        .map(|row| &row.metadata)
                        .expect("candidate metadata present");
                    rendered_display_name(account, meta, &accounts)
                })
                .collect::<Vec<_>>();
            labels.sort();
            bail!(
                "account '{query}' matches multiple lanes: {}",
                labels.join(", ")
            )
        }
    }
}

fn resolve_account_via_cliproxy(env: &Env, query: &str) -> Result<Option<String>> {
    let Some(proxy_account) = find_cliproxy_usage_account(env, query) else {
        return Ok(None);
    };

    let mut filters = Vec::new();
    if !proxy_account.source_account.trim().is_empty() {
        filters.push(proxy_account.source_account.clone());
    }
    if !proxy_account.email.trim().is_empty() {
        filters.push(proxy_account.email.clone());
    }
    if !proxy_account.label.trim().is_empty() {
        filters.push(proxy_account.label.clone());
    }
    let _ = auto_import_cliproxy_new_accounts(env, filters);
    let _ = materialize_cliproxy_lane_roots(env);

    if env.auth_file(&proxy_account.source_account).exists() {
        return Ok(Some(proxy_account.source_account));
    }

    let lane_key = cliproxy_lane_key(&proxy_account);
    if let Some(candidate) = resolved_account_metas(env)?.into_iter().find(|candidate| {
        let meta = &candidate.metadata;
        let same_email = !proxy_account.email.trim().is_empty()
            && meta.email.eq_ignore_ascii_case(&proxy_account.email);
        let same_lane =
            lane_key.is_empty() || lane_key == "unknown" || metadata_lane_key(meta) == lane_key;
        same_email && same_lane
    }) {
        return Ok(Some(candidate.account));
    }

    Ok(None)
}

fn resolve_account(env: &Env, query: &str) -> Result<String> {
    match resolve_saved_account(env, query) {
        Ok(resolved) => Ok(resolved),
        Err(saved_err) => {
            if let Some(resolved) = resolve_account_via_cliproxy(env, query)? {
                Ok(resolved)
            } else {
                Err(saved_err)
            }
        }
    }
}

fn display_name(env: &Env, account: &str) -> Result<String> {
    let accounts = resolved_account_metas(env)?;
    let meta = accounts
        .iter()
        .find(|row| row.account == account)
        .map(|row| row.metadata.clone())
        .unwrap_or_else(|| read_metadata(&env.metadata_file(account)));
    Ok(rendered_display_name(account, &meta, &accounts))
}

fn session_summary(env: &Env) -> Result<(usize, String)> {
    if !env.global_sessions_dir.exists() {
        return Ok((0, String::new()));
    }
    let mut count = 0usize;
    let mut latest: Option<std::time::SystemTime> = None;
    visit_jsonl_files(&env.global_sessions_dir, &mut |path| {
        count += 1;
        if let Ok(meta) = path.metadata()
            && let Ok(mtime) = meta.modified()
        {
            latest = latest.map(|current| current.max(mtime)).or(Some(mtime));
        }
        Ok(())
    })?;
    let last = latest
        .map(|time| {
            let dt: DateTime<Local> = DateTime::from(time);
            dt.format("%Y-%m-%d %H:%M").to_string()
        })
        .unwrap_or_default();
    Ok((count, last))
}

fn cliproxy_usage_snapshot_candidates(env: &Env) -> Vec<PathBuf> {
    if let Ok(value) = env::var("CLIPROXY_CODEX_USAGE_SNAPSHOT") {
        return vec![PathBuf::from(value)];
    }
    let mut candidates = Vec::new();
    for candidate in [
        env::var("CLIPROXY_STATE_HOME").ok().map(PathBuf::from),
        env::var("CLIPROXY_REPO_HOME").ok().map(PathBuf::from),
        env::var("CLIPROXY_HOME").ok().map(PathBuf::from),
        Some(env.base_home.join("cli-proxy-plus")),
        Some(env.base_home.join("Developer").join("cli-proxy-plus")),
    ]
    .into_iter()
    .flatten()
    {
        candidates.push(candidate.join("logs").join("codex-usage.latest.json"));
    }
    candidates.sort();
    candidates.dedup();
    candidates
}

fn cliproxy_usage_snapshot_path(env: &Env) -> PathBuf {
    if let Some(path) = cliproxy_usage_snapshot_candidates(env)
        .into_iter()
        .filter(|path| path.exists())
        .max_by(|left, right| {
            quota_cache_candidate_score(left)
                .cmp(&quota_cache_candidate_score(right))
                .then_with(|| {
                    left.metadata()
                        .and_then(|meta| meta.modified())
                        .ok()
                        .cmp(&right.metadata().and_then(|meta| meta.modified()).ok())
                })
        })
    {
        return path;
    }
    env.base_home
        .join("cli-proxy-plus")
        .join("logs")
        .join("codex-usage.latest.json")
}

fn cliproxy_usage_account_has_live_quota(account: &CliproxyUsageAccount) -> bool {
    account.quota.allowed.is_some()
        || account.quota.limit_reached.is_some()
        || account.quota.primary_window.is_some()
        || account.quota.secondary_window.is_some()
}

fn cliproxy_usage_account_overlay_rank(
    target: &CliproxyUsageAccount,
    donor: &CliproxyUsageAccount,
) -> Option<(i32, bool)> {
    if !cliproxy_usage_account_has_live_quota(donor) {
        return None;
    }
    let same_email =
        !target.email.trim().is_empty() && target.email.eq_ignore_ascii_case(donor.email.trim());
    if target.source_account == donor.source_account && !target.source_account.trim().is_empty() {
        return Some((4, same_email));
    }
    if !same_email {
        return None;
    }
    let target_plan = cliproxy_plan_type(target);
    let donor_plan = cliproxy_plan_type(donor);
    if !target_plan.trim().is_empty() && target_plan == donor_plan {
        return Some((3, true));
    }
    let target_lane = cliproxy_lane_key(target);
    let donor_lane = cliproxy_lane_key(donor);
    if !target_lane.trim().is_empty() && target_lane == donor_lane {
        return Some((2, true));
    }
    Some((1, true))
}

fn load_cliproxy_usage_snapshot(env: &Env) -> Option<CliproxyUsageSnapshot> {
    let primary_path = cliproxy_usage_snapshot_path(env);
    let text = fs::read_to_string(&primary_path).ok()?;
    let mut snapshot = serde_json::from_str::<CliproxyUsageSnapshot>(&text).ok()?;
    let overlay_snapshots = cliproxy_usage_snapshot_candidates(env)
        .into_iter()
        .filter(|path| path.exists() && path != &primary_path)
        .filter_map(|path| {
            fs::read_to_string(path)
                .ok()
                .and_then(|text| serde_json::from_str::<CliproxyUsageSnapshot>(&text).ok())
        })
        .collect::<Vec<_>>();
    if overlay_snapshots.is_empty() {
        return Some(snapshot);
    }
    for account in &mut snapshot.accounts {
        if cliproxy_usage_account_has_live_quota(account) {
            continue;
        }
        let donor = overlay_snapshots
            .iter()
            .flat_map(|snapshot| snapshot.accounts.iter())
            .filter_map(|candidate| {
                cliproxy_usage_account_overlay_rank(account, candidate)
                    .map(|rank| (rank, candidate))
            })
            .max_by(|left, right| left.0.cmp(&right.0))
            .map(|(_, candidate)| candidate.clone());
        if let Some(donor) = donor {
            account.quota = donor.quota;
            if account.alerts.is_empty() {
                account.alerts = donor.alerts;
            }
            if account.plan_type.trim().is_empty() {
                account.plan_type = donor.plan_type;
            }
            if account.plan_tier.trim().is_empty() {
                account.plan_tier = donor.plan_tier;
            }
        }
    }
    Some(snapshot)
}

fn load_all_cliproxy_usage_snapshots(env: &Env) -> Vec<CliproxyUsageSnapshot> {
    cliproxy_usage_snapshot_candidates(env)
        .into_iter()
        .filter(|path| path.exists())
        .filter_map(|path| {
            fs::read_to_string(path)
                .ok()
                .and_then(|text| serde_json::from_str::<CliproxyUsageSnapshot>(&text).ok())
        })
        .collect()
}

fn cliproxy_plan_type(account: &CliproxyUsageAccount) -> String {
    if !account.plan_type.trim().is_empty() {
        account.plan_type.trim().to_string()
    } else {
        account.quota.plan_type.clone().unwrap_or_default()
    }
}

fn cliproxy_lane_key(account: &CliproxyUsageAccount) -> String {
    let lane = if !account.plan_tier.trim().is_empty() {
        account.plan_tier.trim().to_string()
    } else if let Some(plan_tier) = &account.quota.plan_tier {
        plan_tier.trim().to_string()
    } else {
        cliproxy_plan_type(account)
    };
    normalize_lane_key(&lane)
}

fn cliproxy_window_remaining(window: &Option<CliproxyUsageWindow>) -> i64 {
    window
        .as_ref()
        .and_then(|value| value.remaining_percent)
        .unwrap_or(-1)
}

fn render_remaining_percent(value: i64) -> String {
    if value < 0 {
        String::new()
    } else {
        format!("{value}%")
    }
}

fn cliproxy_state(account: &CliproxyUsageAccount) -> String {
    let plan_type = cliproxy_plan_type(account);
    if plan_type == "free" {
        "FREE".to_string()
    } else if account.quota.allowed == Some(false)
        || account.quota.limit_reached == Some(true)
        || account.alerts.iter().any(|alert| {
            matches!(
                alert.as_str(),
                "blocked" | "limit-reached" | "weekly-exhausted"
            )
        })
    {
        "STOP".to_string()
    } else if !account.alerts.is_empty() {
        "WARN".to_string()
    } else {
        "OK".to_string()
    }
}

fn cliproxy_quota_summary(
    account: &CliproxyUsageAccount,
    evidence_level: &str,
) -> CachedQuotaSummary {
    CachedQuotaSummary {
        state: cliproxy_state(account),
        five_remaining: cliproxy_window_remaining(&account.quota.primary_window),
        seven_remaining: cliproxy_window_remaining(&account.quota.secondary_window),
        five_reset_at: account.quota.primary_window.as_ref().and_then(|value| {
            (!value._reset_at.trim().is_empty()).then(|| value._reset_at.clone())
        }),
        seven_reset_at: account.quota.secondary_window.as_ref().and_then(|value| {
            (!value._reset_at.trim().is_empty()).then(|| value._reset_at.clone())
        }),
        evidence_level: evidence_level.to_string(),
        verified_at: None,
    }
}

fn cliproxy_usage_account_match_rank(
    account: &CliproxyUsageAccount,
    resolved: &str,
    meta: &Metadata,
) -> Option<i32> {
    let email = meta.email.trim();
    let lane_key = metadata_lane_key(meta);
    let plan_type = meta.last_known_plan_type.trim();

    if !resolved.is_empty() && account.source_account == resolved {
        return Some(4);
    }

    if !email.is_empty() && !plan_type.is_empty() {
        let plan_type = plan_type.to_ascii_lowercase();
        if account.email.eq_ignore_ascii_case(email)
            && cliproxy_plan_type(account).to_ascii_lowercase() == plan_type
        {
            return Some(3);
        }
    }

    if !email.is_empty()
        && !lane_key.is_empty()
        && lane_key != "unknown"
        && account.email.eq_ignore_ascii_case(email)
        && cliproxy_lane_key(account) == lane_key
    {
        return Some(2);
    }

    if !email.is_empty() && account.email.eq_ignore_ascii_case(email) {
        return Some(1);
    }

    None
}

fn cliproxy_picker_acct(account: &CliproxyUsageAccount) -> String {
    let base = if account.label.trim().is_empty() {
        if account.email.trim().is_empty() {
            account.source_account.trim().to_string()
        } else {
            account.email.trim().to_string()
        }
    } else {
        account.label.trim().to_string()
    };
    let lane_key = cliproxy_lane_key(account);
    if lane_key.is_empty() || lane_key == "unknown" {
        compact_picker_label(&account.source_account, &base, &account.email)
    } else {
        shorten_picker_text(&format!("{base} [{lane_key}]"), 20)
    }
}

fn find_cliproxy_usage_account(env: &Env, query: &str) -> Option<CliproxyUsageAccount> {
    let needle = query.trim();
    if needle.is_empty() {
        return None;
    }
    let lowered = needle.to_ascii_lowercase();
    load_cliproxy_usage_snapshot(env)?
        .accounts
        .into_iter()
        .find(|account| {
            account.source_account == needle
                || (!account.email.trim().is_empty()
                    && account.email.to_ascii_lowercase() == lowered)
                || (!account.label.trim().is_empty()
                    && account.label.to_ascii_lowercase() == lowered)
        })
}

fn visit_jsonl_files<F>(root: &Path, callback: &mut F) -> Result<()>
where
    F: FnMut(&Path) -> Result<()>,
{
    if !root.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            visit_jsonl_files(&path, callback)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            callback(&path)?;
        }
    }
    Ok(())
}

fn build_local_account_records(
    env: &Env,
    source_rows: Vec<ResolvedAccountMeta>,
) -> Result<Vec<AccountRecord>> {
    let active = active_account(env).unwrap_or_default();
    let touched = touched_account(env).unwrap_or_default();
    let (sessions, last_session) = session_summary(env)?;
    let app_server_usage = build_app_server_usage_report(env, true, true, false, false, &[])?;
    let app_server_usage_by_account = app_server_usage
        .accounts
        .iter()
        .cloned()
        .map(|row| (row.account.clone(), row))
        .collect::<std::collections::BTreeMap<_, _>>();
    let app_server_unmanaged_total = app_server_usage.summary.unmanaged_discovered_instances;
    let runtime_env = cdx_wrapper::v2::Env::load();
    let process_usage = v2_process_usage::load_process_usage(&runtime_env);
    let recent_activity = activity::load_activity_usage(&runtime_env);
    let session_usage = v2_sessions::load_session_usage(&runtime_env).unwrap_or_default();
    let routing_memory = load_routing_memory(env);
    let mut rows = Vec::new();
    let mut live_quota_accounts = std::collections::BTreeSet::new();
    for row in source_rows {
        let account = row.account;
        let meta = row.metadata;
        let identity_key = metadata_identity_key(&meta);
        let _account_is_hot = account == active
            || account == touched
            || app_server_usage_by_account.contains_key(&account)
            || process_usage
                .get(&account)
                .is_some_and(|usage| usage.live_processes > 0)
            || recent_activity
                .get(&account)
                .is_some_and(|usage| usage.hot_events > 0 || usage.warm_events > 0)
            || session_usage.get(&account).is_some_and(|usage| {
                usage.hot_sessions > 0 || usage.warm_sessions > 0 || usage.pinned_sessions > 0
            });
        let cached_probe = cached_or_missing_app_server_probe(env, &account);
        let probe_plan_type = cached_probe
            .as_ref()
            .and_then(app_server_probe_plan_type)
            .unwrap_or_else(|| meta.last_known_plan_type.clone());
        let live_quota_summary = cached_probe
            .as_ref()
            .and_then(app_server_quota_summary_from_probe);
        let quota_summary = if live_quota_summary.is_some() {
            live_quota_accounts.insert(account.clone());
            live_quota_summary
        } else {
            cached_quota_summary(env, &account)?
        };
        let routing = routing_memory
            .accounts
            .get(&account)
            .cloned()
            .unwrap_or_default();
        let live_pressure_score = -(process_usage
            .get(&account)
            .map(|usage| usage.live_processes)
            .unwrap_or(0) as i64
            * 10_000
            + recent_activity
                .get(&account)
                .map(|usage| usage.hot_events as i64 * 20 + usage.warm_events as i64 * 5)
                .unwrap_or(0)
            + session_usage
                .get(&account)
                .map(|usage| usage.hot_sessions as i64 * 800 + usage.warm_sessions as i64 * 80)
                .unwrap_or(0)
            + app_server_usage_by_account
                .get(&account)
                .map(|usage| {
                    usage.managed_live_socket_count as i64 * 500
                        + usage.managed_listener_count as i64 * 200
                        + usage.managed_instance_count as i64 * 50
                })
                .unwrap_or(0));
        rows.push(AccountRecord {
            account: account.clone(),
            label: display_name(env, &account)?,
            email: meta.email,
            auth_source: meta.auth_source.clone(),
            identity_key,
            workspace_key: meta.workspace_key,
            workspace_title: meta.workspace_title,
            proven_lane: true,
            note: meta.note,
            favorite: meta.favorite,
            active: account == active,
            touched: account == touched,
            sessions,
            last_session: last_session.clone(),
            sessions_are_shared: true,
            last_known_plan_type: probe_plan_type,
            free_plan_since: meta.free_plan_since,
            route_blocked_reason: meta.route_blocked_reason,
            quota_state: quota_summary
                .as_ref()
                .map(|summary| summary.state.clone())
                .unwrap_or_else(|| "SAVED".to_string()),
            quota_5h: quota_summary
                .as_ref()
                .map(|summary| render_remaining_percent(summary.five_remaining))
                .unwrap_or_default(),
            quota_7d: quota_summary
                .as_ref()
                .map(|summary| render_remaining_percent(summary.seven_remaining))
                .unwrap_or_default(),
            quota_5h_reset: quota_summary
                .as_ref()
                .and_then(|summary| summary.five_reset_at.clone())
                .unwrap_or_default(),
            quota_7d_reset: quota_summary
                .as_ref()
                .and_then(|summary| summary.seven_reset_at.clone())
                .unwrap_or_default(),
            app_server_live_sockets: 0,
            app_server_listeners: 0,
            app_server_managed_instances: 0,
            app_server_stdio_instances: 0,
            app_server_ws_instances: 0,
            app_server_unmanaged_total: 0,
            app_server_summary: String::new(),
            recent_hot_activity: 0,
            recent_warm_activity: 0,
            recent_activity_summary: String::new(),
            active_hot_sessions: 0,
            active_warm_sessions: 0,
            pinned_sessions: 0,
            session_pressure_summary: String::new(),
            live_codex_processes: 0,
            process_pressure_summary: String::new(),
            combined_pressure_score: 0,
            combined_pressure_summary: String::new(),
            routing_learned_score: routing.trust_score_milli,
            routing_launch_count: routing.launch_count,
            routing_success_count: routing.success_count,
            routing_failure_count: routing.failure_count,
            routing_last_selected_at: routing.last_selected_at,
            routing_last_success_at: routing.last_success_at,
            routing_last_failure_at: routing.last_failure_at,
            routing_live_pressure_score: live_pressure_score,
            routing_score_summary: render_routing_score_summary(
                routing.trust_score_milli,
                live_pressure_score,
                routing.launch_count,
                routing.success_count,
                routing.failure_count,
            ),
        });
    }
    apply_app_server_usage_to_account_records(
        &mut rows,
        &app_server_usage_by_account,
        app_server_unmanaged_total,
    );
    apply_process_usage_to_account_records(&mut rows, &process_usage);
    apply_recent_activity_to_account_records(&mut rows, &recent_activity);
    apply_session_usage_to_account_records(&mut rows, &session_usage);
    apply_combined_pressure_to_account_records(&mut rows);
    rows = collapse_duplicate_account_records(rows);

    rows.sort_by(|left, right| {
        (
            !left.active,
            std::cmp::Reverse(left.combined_pressure_score),
            !left.touched,
            !left.favorite,
            left.label.to_ascii_lowercase(),
            left.account.to_ascii_lowercase(),
        )
            .cmp(&(
                !right.active,
                std::cmp::Reverse(right.combined_pressure_score),
                !right.touched,
                !right.favorite,
                right.label.to_ascii_lowercase(),
                right.account.to_ascii_lowercase(),
            ))
    });
    Ok(rows)
}

fn account_records_all(env: &Env) -> Result<Vec<AccountRecord>> {
    build_local_account_records(env, physical_account_metas(env)?)
}

fn row_is_route_blocked(row: &AccountRecord) -> bool {
    !row.route_blocked_reason.trim().is_empty()
}

fn filter_active_account_records(rows: Vec<AccountRecord>) -> Vec<AccountRecord> {
    rows.into_iter()
        .filter(|row| !row_is_route_blocked(row))
        .collect::<Vec<_>>()
}

fn account_records(env: &Env) -> Result<Vec<AccountRecord>> {
    Ok(filter_active_account_records(build_local_account_records(
        env,
        resolved_account_metas(env)?,
    )?))
}

fn print_account_list(env: &Env, all: bool) -> Result<()> {
    let rows = if all {
        account_records_all(env)?
    } else {
        account_records(env)?
    };
    for row in rows {
        let mut badges = Vec::new();
        if row.favorite {
            badges.push("fav");
        }
        if row.active {
            badges.push("active");
        }
        if row.touched {
            badges.push("touched");
        }
        let mut note = row.note.clone();
        if !row.quota_state.trim().is_empty()
            || !row.quota_5h.trim().is_empty()
            || !row.quota_7d.trim().is_empty()
        {
            let quota_summary = format!(
                "quota {} {} {}",
                if row.quota_state.trim().is_empty() {
                    "-"
                } else {
                    row.quota_state.as_str()
                },
                if row.quota_5h.trim().is_empty() {
                    "-"
                } else {
                    row.quota_5h.as_str()
                },
                if row.quota_7d.trim().is_empty() {
                    "-"
                } else {
                    row.quota_7d.as_str()
                },
            );
            note = if note.is_empty() {
                quota_summary
            } else {
                format!("{} | {}", quota_summary, note)
            };
        }
        if !row.combined_pressure_summary.trim().is_empty() {
            note = if note.is_empty() {
                row.combined_pressure_summary.clone()
            } else {
                format!("{} | {}", row.combined_pressure_summary, note)
            };
        }
        if !row.process_pressure_summary.trim().is_empty() {
            note = if note.is_empty() {
                row.process_pressure_summary.clone()
            } else {
                format!("{} | {}", row.process_pressure_summary, note)
            };
        }
        if !row.session_pressure_summary.trim().is_empty() {
            note = if note.is_empty() {
                row.session_pressure_summary.clone()
            } else {
                format!("{} | {}", row.session_pressure_summary, note)
            };
        }
        if !row.recent_activity_summary.trim().is_empty() {
            note = if note.is_empty() {
                row.recent_activity_summary.clone()
            } else {
                format!("{} | {}", row.recent_activity_summary, note)
            };
        }
        if !row.app_server_summary.trim().is_empty() {
            note = if note.is_empty() {
                row.app_server_summary.clone()
            } else {
                format!("{} | {}", row.app_server_summary, note)
            };
        }
        if !badges.is_empty() {
            let suffix = format!("[{}]", badges.join(" "));
            note = if note.is_empty() {
                suffix
            } else {
                format!("{note} {suffix}")
            };
        }
        println!(
            "{}\t{}\t{}\t{}\t{}",
            row.label, row.email, note, row.sessions, row.last_session
        );
    }
    Ok(())
}

fn rendered_remaining_percent(value: &str) -> i32 {
    value
        .trim()
        .strip_suffix('%')
        .and_then(|value| value.parse::<i32>().ok())
        .unwrap_or(-1)
}

fn account_record_state_rank(state: &str) -> i32 {
    match state {
        "OK" => 4,
        "WARN" => 3,
        "FREE" => 2,
        "STOP" => 1,
        "SAVED" | "ERR" | "" => 0,
        _ => 0,
    }
}

fn account_record_quota_rank(row: &AccountRecord) -> (i32, i32, i32, i32) {
    let seven = rendered_remaining_percent(&row.quota_7d);
    let five = rendered_remaining_percent(&row.quota_5h);
    (
        account_record_state_rank(&row.quota_state),
        (seven >= 0) as i32,
        seven,
        five,
    )
}

fn account_record_auth_source_rank(row: &AccountRecord) -> i32 {
    match row.auth_source.trim().to_ascii_lowercase().as_str() {
        "fresh_login" | "native_login" => 4,
        "cliproxy_import" | "bootstrap_import" => 0,
        _ => 2,
    }
}

fn choose_preferred_account_record(group: Vec<AccountRecord>) -> AccountRecord {
    group
        .into_iter()
        .max_by(|left, right| {
            (
                left.active,
                left.touched,
                left.favorite,
                left.proven_lane,
                account_record_auth_source_rank(left),
                account_record_quota_rank(left),
                left.note != "proxy",
                left.note.contains("cli-proxy-plus"),
                !left.route_blocked_reason.is_empty(),
                !left.last_known_plan_type.is_empty(),
                std::cmp::Reverse(left.account.len()),
                std::cmp::Reverse(left.account.as_str()),
            )
                .cmp(&(
                    right.active,
                    right.touched,
                    right.favorite,
                    right.proven_lane,
                    account_record_auth_source_rank(right),
                    account_record_quota_rank(right),
                    right.note != "proxy",
                    right.note.contains("cli-proxy-plus"),
                    !right.route_blocked_reason.is_empty(),
                    !right.last_known_plan_type.is_empty(),
                    std::cmp::Reverse(right.account.len()),
                    std::cmp::Reverse(right.account.as_str()),
                ))
        })
        .expect("account group should not be empty")
}

fn collapse_duplicate_account_records(rows: Vec<AccountRecord>) -> Vec<AccountRecord> {
    let mut grouped = std::collections::BTreeMap::<String, Vec<AccountRecord>>::new();
    let mut visible = Vec::new();

    for row in rows {
        let key = row.account.trim().to_ascii_lowercase();
        if key.is_empty() {
            visible.push(row);
        } else {
            grouped.entry(key).or_default().push(row);
        }
    }

    visible.extend(grouped.into_values().map(choose_preferred_account_record));
    visible
}

fn shorten_picker_text(value: &str, limit: usize) -> String {
    let text = value.trim();
    if text.chars().count() <= limit {
        return text.to_string();
    }
    if limit <= 3 {
        return text.chars().take(limit).collect();
    }
    let prefix: String = text.chars().take(limit - 3).collect();
    format!("{prefix}...")
}

fn compact_picker_label(account: &str, label: &str, email: &str) -> String {
    let label = label.trim();
    let email = email.trim().to_ascii_lowercase();
    if !label.is_empty() && !label.contains('@') && label.chars().count() <= 12 {
        return label.to_string();
    }

    let local = email
        .split_once('@')
        .map(|(local, _)| local)
        .filter(|local| !local.is_empty())
        .unwrap_or(if !label.is_empty() { label } else { account });

    let parts = local
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| {
            !part.is_empty()
                && !matches!(*part, "chatgpt" | "com" | "gmail" | "southernwind" | "xyz")
        })
        .collect::<Vec<_>>();

    let mut candidate =
        parts
            .first()
            .copied()
            .unwrap_or(if !local.is_empty() { local } else { account });
    if matches!(candidate, "dot" | "at")
        && let Some(next) = parts.get(1)
    {
        candidate = next;
    }
    shorten_picker_text(candidate, 12)
}

fn routing_memory_path(env: &Env) -> PathBuf {
    env.global_cache_dir.join("cdx-routing-memory.json")
}

fn load_routing_memory(env: &Env) -> RoutingMemory {
    let path = routing_memory_path(env);
    let Ok(contents) = fs::read_to_string(path) else {
        return RoutingMemory::default();
    };
    serde_json::from_str(&contents).unwrap_or_default()
}

fn save_routing_memory(env: &Env, memory: &RoutingMemory) -> Result<()> {
    let path = routing_memory_path(env);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let rendered = format!("{}\n", serde_json::to_string_pretty(memory)?);
    fs::write(&path, rendered)?;
    ensure_owner_only_file(&path)?;
    Ok(())
}

fn routing_memory_score(memory: &RoutingMemory, account: &str) -> i64 {
    memory
        .accounts
        .get(account)
        .map(|entry| entry.trust_score_milli)
        .unwrap_or_default()
}

fn render_routing_score_summary(
    trust_score_milli: i64,
    live_pressure_score: i64,
    launches: u64,
    successes: u64,
    failures: u64,
) -> String {
    format!(
        "learned:{trust_score_milli} pressure:{live_pressure_score} launches:{launches} ok:{successes} fail:{failures}"
    )
}

fn touch_routing_memory_on_launch(env: &Env, account: &str) -> Result<()> {
    let mut memory = load_routing_memory(env);
    let entry = memory.accounts.entry(account.to_string()).or_default();
    entry.launch_count += 1;
    entry.last_selected_at = now_rfc3339();
    save_routing_memory(env, &memory)
}

fn update_routing_memory_for_exit_code(env: &Env, account: &str, code: Option<i32>) -> Result<()> {
    let Some(code) = code else {
        return Ok(());
    };
    if code == 130 {
        return Ok(());
    }

    let mut memory = load_routing_memory(env);
    let entry = memory.accounts.entry(account.to_string()).or_default();
    let now = now_rfc3339();
    if code == 0 {
        entry.success_count += 1;
        entry.last_success_at = now;
        entry.trust_score_milli = (entry.trust_score_milli + 120).clamp(-1000, 1000);
    } else {
        entry.failure_count += 1;
        entry.last_failure_at = now;
        entry.trust_score_milli = (entry.trust_score_milli - 180).clamp(-1000, 1000);
    }
    save_routing_memory(env, &memory)
}

fn duplicate_picker_alias(email: &str, account: &str, ordinal: usize) -> String {
    let local = email
        .split_once('@')
        .map(|(local, _)| local)
        .unwrap_or(account)
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    let letters = local
        .chars()
        .filter(|ch| ch.is_ascii_alphabetic())
        .collect::<String>();
    let digits = local
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .collect::<String>();
    let consonants = letters
        .chars()
        .filter(|ch| !"aeiou".contains(*ch))
        .collect::<String>();
    let mut stem = if consonants.len() >= 3 {
        consonants.chars().take(3).collect::<String>()
    } else if letters.len() >= 3 {
        letters.chars().take(3).collect::<String>()
    } else {
        "dup".to_string()
    };
    if let Some(last_digit) = digits.chars().last() {
        stem.push(last_digit);
    }
    let suffix = char::from_u32(('a' as u32) + ordinal.saturating_sub(1) as u32).unwrap_or('z');
    shorten_picker_text(&format!("{stem}{suffix}"), 12)
}

fn picker_state_rank(state: &str) -> i32 {
    match state {
        "OK" => 0,
        "WARN" => 1,
        "SAVED" => 2,
        "-" => 2,
        "STOP" => 3,
        _ => 4,
    }
}

fn build_picker_state(env: &Env) -> Result<PickerState> {
    let (count, last) = session_summary(env)?;
    let sessions_hint = if count > 0 && !last.is_empty() {
        format!("{count} sess, last {last}")
    } else {
        "no local sessions".to_string()
    };

    let quota_fresh = quota_cache_file()
        .as_deref()
        .is_some_and(quota_cache_is_fresh);

    let accounts = resolved_account_metas(env)?;
    let pressure_by_account = build_local_account_records(env, physical_account_metas(env)?)?
        .into_iter()
        .map(|row| (row.account, row.combined_pressure_score))
        .collect::<std::collections::BTreeMap<_, _>>();
    let routing_memory = load_routing_memory(env);
    let proxy_snapshot = load_cliproxy_usage_snapshot(env);
    if accounts.is_empty()
        && proxy_snapshot
            .as_ref()
            .map(|snapshot| snapshot.accounts.is_empty())
            .unwrap_or(true)
    {
        bail!("no saved accounts yet");
    }

    let mut rows = Vec::new();
    let mut email_counts = std::collections::BTreeMap::<String, usize>::new();
    let mut multi_lane_identities = std::collections::BTreeSet::<String>::new();
    for row in &accounts {
        let identity_key = metadata_identity_key(&row.metadata);
        if identity_key.is_empty() {
            continue;
        }
        let lane_count = accounts
            .iter()
            .filter(|candidate| metadata_identity_key(&candidate.metadata) == identity_key)
            .map(|candidate| metadata_lane_key(&candidate.metadata))
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        if lane_count > 1 {
            multi_lane_identities.insert(identity_key);
        }
    }
    for row in &accounts {
        let account = &row.account;
        let meta = &row.metadata;
        let email_key = meta.email.trim().to_ascii_lowercase();
        if !email_key.is_empty() {
            *email_counts.entry(email_key).or_default() += 1;
        }

        let rendered_label = rendered_display_name(account, meta, &accounts);
        let summary = cached_quota_summary(env, account)?;
        let (state, five_remaining, seven_remaining, evidence_level, _verified_at) =
            if let Some(summary) = summary {
                (
                    summary.state,
                    summary.five_remaining.max(-1),
                    summary.seven_remaining.max(-1),
                    summary.evidence_level,
                    summary.verified_at,
                )
            } else {
                ("SAVED".to_string(), -1, -1, "saved_only".to_string(), None)
            };
        let five = if five_remaining >= 0 {
            format!("{five_remaining}%")
        } else {
            "-".to_string()
        };
        let seven = if seven_remaining >= 0 {
            format!("{seven_remaining}%")
        } else {
            "-".to_string()
        };

        let mut tags = Vec::new();
        let note_key = meta.note.trim().to_ascii_lowercase();
        if note_key == "main" {
            tags.push("main".to_string());
        }
        if note_key.contains("imported from cli-proxy-plus") {
            tags.push("ext".to_string());
        }
        if meta.favorite {
            tags.push("fav".to_string());
        }
        if let Some(tag) = evidence_tag(&evidence_level) {
            tags.push(tag.to_string());
        }

        let acct = if multi_lane_identities.contains(&metadata_identity_key(meta)) {
            shorten_picker_text(&rendered_label, 20)
        } else {
            compact_picker_label(account, &rendered_label, &meta.email)
        };

        rows.push(PickerRow {
            account: account.clone(),
            acct,
            email: meta.email.clone(),
            tag: if tags.is_empty() {
                "-".to_string()
            } else {
                tags.join(",")
            },
            state: state.clone(),
            five,
            seven,
            detail: String::new(),
            favorite: meta.favorite,
            five_remaining,
            seven_remaining,
            state_rank: picker_state_rank(&state),
            evidence_rank: evidence_rank(&evidence_level),
            learned_score: routing_memory_score(&routing_memory, account),
            live_pressure_score: -(*pressure_by_account.get(account).unwrap_or(&0) as i64),
            lane_key: metadata_lane_key(meta),
            identity_key: metadata_identity_key(meta),
            multi_lane_identity: multi_lane_identities.contains(&metadata_identity_key(meta)),
            proxy_only: false,
            smart_resume_eligible: matches!(
                evidence_level.as_str(),
                "live_verified" | "fallback_verified"
            ) && matches!(state.as_str(), "OK" | "WARN"),
        });
    }

    let mut local_keys = std::collections::BTreeSet::<(String, String, String)>::new();
    for row in &accounts {
        local_keys.insert((
            row.account.clone(),
            row.metadata.email.trim().to_ascii_lowercase(),
            metadata_lane_key(&row.metadata),
        ));
    }
    if let Some(snapshot) = proxy_snapshot {
        for account in snapshot.accounts {
            let lane_key = cliproxy_lane_key(&account);
            let email_key = account.email.trim().to_ascii_lowercase();
            let dedupe_key = (account.source_account.clone(), email_key, lane_key.clone());
            let seen_locally = local_keys.contains(&dedupe_key)
                || local_keys
                    .iter()
                    .any(|(existing_account, existing_email, existing_lane)| {
                        existing_account == &account.source_account
                            || (!account.email.trim().is_empty()
                                && existing_email == &account.email.trim().to_ascii_lowercase()
                                && existing_lane == &lane_key)
                    });
            if seen_locally {
                continue;
            }
            if !account.email.trim().is_empty() {
                *email_counts
                    .entry(account.email.trim().to_ascii_lowercase())
                    .or_default() += 1;
            }

            let state = cliproxy_state(&account);
            let five_remaining = cliproxy_window_remaining(&account.quota.primary_window);
            let seven_remaining = cliproxy_window_remaining(&account.quota.secondary_window);
            rows.push(PickerRow {
                account: account.source_account.clone(),
                acct: cliproxy_picker_acct(&account),
                email: account.email.clone(),
                tag: "proxy".to_string(),
                state: state.clone(),
                five: if five_remaining >= 0 {
                    format!("{five_remaining}%")
                } else {
                    "-".to_string()
                },
                seven: if seven_remaining >= 0 {
                    format!("{seven_remaining}%")
                } else {
                    "-".to_string()
                },
                detail: "proxy-only".to_string(),
                favorite: false,
                five_remaining,
                seven_remaining,
                state_rank: picker_state_rank(&state),
                evidence_rank: evidence_rank("live_verified"),
                learned_score: routing_memory_score(&routing_memory, &account.source_account),
                live_pressure_score: 0,
                lane_key,
                identity_key: account.identity.trim().to_string(),
                multi_lane_identity: false,
                proxy_only: true,
                smart_resume_eligible: matches!(state.as_str(), "OK" | "WARN"),
            });
        }
    }

    let mut duplicate_seen = std::collections::BTreeMap::<String, usize>::new();
    for row in &mut rows {
        let email_key = row.email.trim().to_ascii_lowercase();
        if !row.multi_lane_identity
            && !email_key.is_empty()
            && email_counts.get(&email_key).copied().unwrap_or_default() > 1
        {
            let ordinal = duplicate_seen
                .entry(email_key.clone())
                .and_modify(|count| *count += 1)
                .or_insert(1);
            if row.tag == "-" {
                row.tag = "dup".to_string();
            } else {
                row.tag = format!("{},dup", row.tag);
            }
            row.acct = duplicate_picker_alias(&row.email, &row.account, *ordinal);
        }
    }

    rows.sort_by(|left, right| {
        (
            left.state_rank,
            left.evidence_rank,
            -left.five_remaining,
            -left.seven_remaining,
            -left.learned_score,
            -left.live_pressure_score,
            !left.favorite,
            left.acct.to_ascii_lowercase(),
            left.account.to_ascii_lowercase(),
        )
            .cmp(&(
                right.state_rank,
                right.evidence_rank,
                -right.five_remaining,
                -right.seven_remaining,
                -right.learned_score,
                -right.live_pressure_score,
                !right.favorite,
                right.acct.to_ascii_lowercase(),
                right.account.to_ascii_lowercase(),
            ))
    });

    let free_hidden = rows.iter().filter(|row| row.state == "FREE").count();
    let has_non_free = rows.iter().any(|row| row.state != "FREE");
    let visible_rows = if has_non_free {
        rows.into_iter()
            .filter(|row| row.state != "FREE")
            .collect::<Vec<_>>()
    } else {
        rows
    };

    Ok(PickerState {
        sessions_hint,
        quota_fresh,
        free_hidden: if has_non_free { free_hidden } else { 0 },
        rows: visible_rows,
    })
}

fn prompt_line(prompt: &str) -> Result<String> {
    let mut stderr = std::io::stderr().lock();
    stderr.write_all(prompt.as_bytes())?;
    stderr.flush()?;
    let mut input = String::new();
    let read = std::io::stdin().read_line(&mut input)?;
    if read == 0 {
        bail!("input closed");
    }
    Ok(input.trim().to_string())
}

fn confirm_prompt(prompt: &str) -> Result<bool> {
    let answer = prompt_line(&format!("{prompt} [y/N]: "))?;
    Ok(matches!(answer.to_ascii_lowercase().as_str(), "y" | "yes"))
}

fn pick_account_interactive(env: &Env) -> Result<String> {
    let state = build_picker_state(env)?;
    loop {
        eprintln!("Choose a Codex account");
        eprintln!("  {}", state.sessions_hint);
        if state.quota_fresh {
            eprintln!("  STOP asks for confirmation before use.");
        } else {
            eprintln!("  Quota cache is stale — showing saved or unverified account states.");
        }
        if state.free_hidden > 0 {
            eprintln!("  FREE hidden: {}", state.free_hidden);
        }
        eprintln!();
        eprintln!("  #   acct                 st     5h    7d    tag");
        eprintln!("  --- -------------------- ------ ----- ----- ------------");
        for (idx, row) in state.rows.iter().enumerate() {
            eprintln!(
                "  {:<3} {:<20} {:<6} {:>5} {:>5} {}",
                format!("{})", idx + 1),
                row.acct,
                row.state,
                row.five,
                row.seven,
                row.tag
            );
        }
        eprintln!();
        let choice = prompt_line("Enter number: ")?;
        let Ok(choice) = choice.parse::<usize>() else {
            eprintln!("Please enter a number.");
            continue;
        };
        if choice == 0 || choice > state.rows.len() {
            eprintln!("Choice out of range.");
            continue;
        }

        let selected = &state.rows[choice - 1];
        let selected_email = if selected.email.trim().is_empty() {
            "-".to_string()
        } else {
            selected.email.clone()
        };
        let mut summary = format!("  selected: {} | {}", selected.acct, selected_email);
        if selected.tag != "-" {
            summary.push_str(&format!(" | {}", selected.tag));
        }
        if !selected.detail.is_empty() {
            summary.push_str(&format!(" | {}", selected.detail));
        }
        eprintln!("{summary}");

        if state.quota_fresh
            && selected.state == "STOP"
            && !confirm_prompt(&format!(
                "That account is STOP (5h {} / 7d {}). Use it anyway?",
                selected.five, selected.seven
            ))?
        {
            continue;
        }
        return resolve_picker_row_account(env, selected);
    }
}

fn resolve_picker_row_account(env: &Env, row: &PickerRow) -> Result<String> {
    if !row.proxy_only {
        return Ok(row.account.clone());
    }

    let filters = [row.account.clone(), row.email.clone()]
        .into_iter()
        .filter(|value| !value.trim().is_empty())
        .collect::<Vec<_>>();
    let _ = auto_import_cliproxy_new_accounts(env, filters);
    let _ = materialize_cliproxy_lane_roots(env);

    if env.auth_file(&row.account).exists() {
        return Ok(row.account.clone());
    }

    if let Some(candidate) = resolved_account_metas(env)?.into_iter().find(|candidate| {
        let meta = &candidate.metadata;
        let same_lane = row.lane_key.is_empty()
            || row.lane_key == "unknown"
            || metadata_lane_key(meta) == row.lane_key;
        let same_email =
            !row.email.trim().is_empty() && meta.email.eq_ignore_ascii_case(&row.email);
        same_lane && same_email
    }) {
        return Ok(candidate.account);
    }

    bail!(
        "selected proxy account '{}' is visible in cli-proxy-plus, but cdx-wrapper could not materialize a local auth root for it yet",
        row.account
    );
}

fn join_args(args: &[OsString]) -> String {
    args.iter()
        .map(|arg| arg.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

fn read_link_target(path: &Path) -> Option<PathBuf> {
    fs::read_link(path).ok()
}

fn ensure_home(env: &Env, account: &str) -> Result<()> {
    fs::create_dir_all(env.account_home(account))?;
    Ok(())
}

fn ensure_shared_file_link(target: &Path, shared: &Path, backup_suffix: &str) -> Result<()> {
    ensure_shared_dir_link(target, shared, backup_suffix)
}

fn ensure_optional_shared_dir_link(
    target: &Path,
    shared: &Path,
    backup_suffix: &str,
) -> Result<()> {
    if !shared.exists() {
        return Ok(());
    }
    ensure_shared_dir_link(target, shared, backup_suffix)
}

fn ensure_optional_shared_file_link(
    target: &Path,
    shared: &Path,
    backup_suffix: &str,
) -> Result<()> {
    if !shared.exists() {
        return Ok(());
    }
    ensure_shared_file_link(target, shared, backup_suffix)
}

fn ensure_shared_dir_link(target: &Path, shared: &Path, backup_suffix: &str) -> Result<()> {
    if let Some(parent) = shared.parent() {
        fs::create_dir_all(parent)?;
    }
    if shared.extension().is_some() {
        if !shared.exists() {
            fs::write(shared, "")?;
        }
    } else {
        fs::create_dir_all(shared)?;
    }
    if target.is_symlink() {
        if read_link_target(target).as_deref() == Some(shared) {
            return Ok(());
        }
        fs::remove_file(target)?;
    }
    if target.exists() {
        let backup = target.with_file_name(format!(
            "{}.{}.bak",
            target
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("entry"),
            backup_suffix
        ));
        if !backup.exists() {
            fs::rename(target, &backup)?;
        } else if target.is_dir() {
            fs::remove_dir_all(target)?;
        } else {
            fs::remove_file(target)?;
        }
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    symlink_path(shared, target)
}

fn ensure_shared_config(env: &Env, account: &str) -> Result<()> {
    let home_dir = env.account_home(account);
    let account_codex_dir = home_dir.join(".codex");
    fs::create_dir_all(&account_codex_dir)?;
    fs::create_dir_all(&env.global_codex_dir)?;

    let global_models_cache = env.global_codex_dir.join("models_cache.json");
    let global_version = env.global_codex_dir.join("version.json");
    let global_personality_migration = env.global_codex_dir.join(".personality_migration");
    let global_skills = env.global_codex_dir.join("skills");
    let global_memories = env.global_codex_dir.join("memories");
    let global_rules = env.global_codex_dir.join("rules");
    let global_vendor_imports = env.global_codex_dir.join("vendor_imports");

    ensure_shared_file_link(
        &account_codex_dir.join("config.toml"),
        &env.global_config_file,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join("AGENTS.md"),
        &env.global_agents_file,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join("models_cache.json"),
        &global_models_cache,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join("version.json"),
        &global_version,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join(".personality_migration"),
        &global_personality_migration,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join("history.jsonl"),
        &env.global_history_file,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join("session_index.jsonl"),
        &env.global_session_index_file,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join("state_5.sqlite"),
        &env.global_state_sqlite_file,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("skills"),
        &global_skills,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("memories"),
        &global_memories,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("rules"),
        &global_rules,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("vendor_imports"),
        &global_vendor_imports,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("cache"),
        &env.global_cache_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("log"),
        &env.global_log_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("sessions"),
        &env.global_sessions_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("shell_snapshots"),
        &env.global_shell_snapshots_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("sqlite"),
        &env.global_sqlite_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("tmp"),
        &env.global_tmp_dir,
        "account-local",
    )?;
    Ok(())
}

fn ensure_shared_runtime_home(env: &Env, account: &str) -> Result<()> {
    let home_dir = env.account_home(account);
    ensure_optional_shared_dir_link(
        &home_dir.join(".config"),
        &env.base_home.join(".config"),
        "account-local",
    )?;
    ensure_optional_shared_dir_link(
        &home_dir.join(".ssh"),
        &env.base_home.join(".ssh"),
        "account-local",
    )?;
    ensure_optional_shared_file_link(
        &home_dir.join(".npmrc"),
        &env.base_home.join(".npmrc"),
        "account-local",
    )?;
    ensure_optional_shared_dir_link(
        &home_dir.join(".acpx"),
        &env.base_home.join(".acpx"),
        "account-local",
    )?;
    fs::create_dir_all(env.base_home.join(".cache"))?;
    fs::create_dir_all(env.base_home.join(".local/share"))?;
    fs::create_dir_all(env.base_home.join(".local/state"))?;
    fs::create_dir_all(home_dir.join(".local"))?;
    ensure_shared_dir_link(
        &home_dir.join(".cache"),
        &env.base_home.join(".cache"),
        "account-local",
    )?;
    ensure_shared_dir_link(
        &home_dir.join(".local/share"),
        &env.base_home.join(".local/share"),
        "account-local",
    )?;
    ensure_shared_dir_link(
        &home_dir.join(".local/state"),
        &env.base_home.join(".local/state"),
        "account-local",
    )?;
    ensure_optional_shared_dir_link(
        &home_dir.join(".npm"),
        &env.base_home.join(".npm"),
        "account-local",
    )?;
    ensure_optional_shared_dir_link(
        &home_dir.join("go"),
        &env.base_home.join("go"),
        "account-local",
    )?;
    Ok(())
}

fn preferred_interactive_shell() -> Result<String> {
    #[cfg(windows)]
    {
        if which::which("pwsh").is_ok() {
            return Ok("pwsh".to_string());
        }
        if which::which("powershell").is_ok() {
            return Ok("powershell".to_string());
        }
    }
    if which::which("zsh").is_ok() {
        return Ok("zsh".to_string());
    }
    if which::which("bash").is_ok() {
        return Ok("bash".to_string());
    }
    bail!("could not find a supported interactive shell")
}

fn ensure_account_shell_zdotdir(env: &Env, account: &str) -> Result<PathBuf> {
    let home_dir = env.account_home(account);
    let zdotdir = home_dir.join(".cdx-zdotdir");
    let zsh_sessions = home_dir.join(".zsh_sessions");
    fs::create_dir_all(&zdotdir)?;
    fs::create_dir_all(&zsh_sessions)?;
    symlink_path(&zsh_sessions, &zdotdir.join(".zsh_sessions"))?;
    fs::write(
        zdotdir.join(".zshenv"),
        format!(
            "[[ -f \"{}\" ]] && source \"{}\"\nexport HISTFILE=\"{}\"\n",
            env.base_home.join(".zshenv").display(),
            env.base_home.join(".zshenv").display(),
            home_dir.join(".zsh_history").display()
        ),
    )?;
    fs::write(
        zdotdir.join(".zprofile"),
        format!(
            "[[ -f \"{}\" ]] && source \"{}\"\n",
            env.base_home.join(".zprofile").display(),
            env.base_home.join(".zprofile").display()
        ),
    )?;
    fs::write(
        zdotdir.join(".zshrc"),
        format!(
            "[[ -f \"{}\" ]] && source \"{}\"\nexport HISTFILE=\"{}\"\n",
            env.base_home.join(".zshrc").display(),
            env.base_home.join(".zshrc").display(),
            home_dir.join(".zsh_history").display()
        ),
    )?;
    fs::write(
        zdotdir.join(".zlogin"),
        format!(
            "[[ -f \"{}\" ]] && source \"{}\"\n",
            env.base_home.join(".zlogin").display(),
            env.base_home.join(".zlogin").display()
        ),
    )?;
    Ok(zdotdir)
}

fn ensure_account_shell_bashrc(env: &Env, account: &str) -> Result<PathBuf> {
    let home_dir = env.account_home(account);
    let rcfile = home_dir.join(".cdx-bashrc");
    fs::write(
        &rcfile,
        format!(
            "[[ -f \"{}\" ]] && source \"{}\"\nexport HISTFILE=\"{}\"\n",
            env.base_home.join(".bashrc").display(),
            env.base_home.join(".bashrc").display(),
            home_dir.join(".bash_history").display()
        ),
    )?;
    Ok(rcfile)
}

fn codex_session_binary(env: &Env) -> Result<PathBuf> {
    if let Ok(value) = env::var("CODEX_SESSION_BIN") {
        let path = PathBuf::from(value);
        if path.exists() {
            return Ok(path);
        }
    }
    find_rust_binary(env, "codex-session")
}

fn codex_auth_binary(env: &Env) -> Result<PathBuf> {
    if let Ok(value) = env::var("CODEX_AUTH_BIN") {
        let path = PathBuf::from(value);
        if path.exists() {
            return Ok(path);
        }
    }
    find_rust_binary(env, "codex-auth")
}

fn find_command(name: &str) -> Result<PathBuf> {
    which::which(name).with_context(|| format!("failed to locate {name}"))
}

fn cliproxy_repo_home() -> Option<PathBuf> {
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

fn cliproxy_state_home() -> Option<PathBuf> {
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

fn cliproxy_auth_home() -> Option<PathBuf> {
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

fn quota_tool() -> Option<PathBuf> {
    env::var("CODEX_QUOTA_TOOL")
        .ok()
        .map(PathBuf::from)
        .or_else(|| cliproxy_repo_home().map(|path| path.join("codex-usage")))
}

fn usage_tool(live: bool) -> Option<PathBuf> {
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

fn quota_cache_candidate_score(path: &Path) -> (usize, usize, usize) {
    let Ok(contents) = fs::read_to_string(path) else {
        return (0, 0, 0);
    };
    let Ok(value) = serde_json::from_str::<Value>(&contents) else {
        return (0, 0, 0);
    };
    let Some(rows) = value.get("accounts").and_then(Value::as_array) else {
        return (0, 0, 0);
    };
    let lane_rows = rows
        .iter()
        .filter(|row| {
            row.get("lane_key")
                .and_then(Value::as_str)
                .is_some_and(|value| !normalize_lane_key(value).is_empty())
        })
        .count();
    let record_rows = rows
        .iter()
        .filter(|row| row.get("record_key").and_then(Value::as_str).is_some())
        .count();
    (lane_rows, record_rows, rows.len())
}

fn autodetect_quota_cache_file() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(state_home) = cliproxy_state_home() {
        candidates.push(state_home.join("logs").join("codex-usage.latest.json"));
    }
    if let Some(repo_home) = cliproxy_repo_home() {
        candidates.push(repo_home.join("logs").join("codex-usage.latest.json"));
    }
    candidates.sort();
    candidates.dedup();
    candidates
        .into_iter()
        .filter(|path| path.exists())
        .max_by(|left, right| {
            quota_cache_candidate_score(left)
                .cmp(&quota_cache_candidate_score(right))
                .then_with(|| {
                    left.metadata()
                        .and_then(|meta| meta.modified())
                        .ok()
                        .cmp(&right.metadata().and_then(|meta| meta.modified()).ok())
                })
        })
}

fn scrub_provider_env(command: &mut Command) {
    if env_flag_enabled(PRESERVE_PROVIDER_ENV_FLAG) {
        return;
    }
    // Wrapped Codex launches should follow saved ChatGPT auth, not ambient host overrides.
    for key in SCRUBBED_PROVIDER_ENV_VARS {
        command.env_remove(key);
    }
}

fn env_flag_enabled(key: &str) -> bool {
    env::var_os(key).is_some_and(|value| {
        let normalized = value.to_string_lossy().trim().to_ascii_lowercase();
        !normalized.is_empty() && normalized != "0" && normalized != "false" && normalized != "no"
    })
}

fn codex_env_command(env: &Env, account: &str) -> Result<Command> {
    let codex = find_command("codex")?;
    let home_dir = env.account_home(account);
    let mut command = Command::new(codex);
    scrub_provider_env(&mut command);
    if let Some(real_codex) = resolve_real_codex_bin() {
        command.env("REAL_CODEX_BIN", real_codex);
    }
    command.env("HOME", &home_dir);
    command.env("REAL_HOME", &env.base_home);
    command.env(
        "ZDOTDIR",
        env::var("CDX_ZDOTDIR_OVERRIDE").unwrap_or_else(|_| env.base_home.display().to_string()),
    );
    command.env(
        "XDG_CONFIG_HOME",
        env::var("CDX_XDG_CONFIG_HOME_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".config").display().to_string()),
    );
    command.env(
        "GH_CONFIG_DIR",
        env::var("CDX_GH_CONFIG_DIR_OVERRIDE").unwrap_or_else(|_| {
            env.base_home
                .join(".config")
                .join("gh")
                .display()
                .to_string()
        }),
    );
    command.env(
        "HISTFILE",
        env::var("CDX_HISTFILE_OVERRIDE")
            .unwrap_or_else(|_| home_dir.join(".zsh_history").display().to_string()),
    );
    command.env(
        "XDG_CACHE_HOME",
        env::var("CDX_XDG_CACHE_HOME_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".cache").display().to_string()),
    );
    command.env(
        "XDG_DATA_HOME",
        env::var("CDX_XDG_DATA_HOME_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".local/share").display().to_string()),
    );
    command.env(
        "XDG_STATE_HOME",
        env::var("CDX_XDG_STATE_HOME_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".local/state").display().to_string()),
    );
    command.env(
        "GOPATH",
        env::var("CDX_GOPATH_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join("go").display().to_string()),
    );
    command.env(
        "GOCACHE",
        env::var("CDX_GOCACHE_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".cache/go-build").display().to_string()),
    );
    command.env(
        "GOMODCACHE",
        env::var("CDX_GOMODCACHE_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join("go/pkg/mod").display().to_string()),
    );
    command.env(
        "NPM_CONFIG_CACHE",
        env::var("CDX_NPM_CONFIG_CACHE_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".cache/npm").display().to_string()),
    );
    command.env(
        "PLAYWRIGHT_BROWSERS_PATH",
        env::var("CDX_PLAYWRIGHT_BROWSERS_PATH_OVERRIDE").unwrap_or_else(|_| {
            env.base_home
                .join(".cache/ms-playwright")
                .display()
                .to_string()
        }),
    );
    #[cfg(windows)]
    {
        command.env("USERPROFILE", &home_dir);
        command.env(
            "APPDATA",
            env::var("CDX_APPDATA_OVERRIDE").unwrap_or_else(|_| {
                home_dir
                    .join("AppData")
                    .join("Roaming")
                    .display()
                    .to_string()
            }),
        );
        command.env(
            "LOCALAPPDATA",
            env::var("CDX_LOCALAPPDATA_OVERRIDE")
                .unwrap_or_else(|_| home_dir.join("AppData").join("Local").display().to_string()),
        );
    }
    if let Ok(sock) = env::var("SSH_AUTH_SOCK") {
        command.env("SSH_AUTH_SOCK", sock);
    }
    Ok(command)
}

fn run_capture_json(command: &mut Command, context: &str) -> Result<Value> {
    let output = command.output().with_context(|| context.to_string())?;
    if !output.status.success() {
        bail!(
            "{context}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    serde_json::from_slice(&output.stdout)
        .with_context(|| format!("failed to parse JSON from {context}"))
}

fn auth_summary_rows(env: &Env) -> Result<Vec<AuthSummaryRow>> {
    let mut command = Command::new(codex_auth_binary(env)?);
    command.arg("summary").arg("--all").arg("--json");
    let value = run_capture_json(&mut command, "codex-auth summary")?;
    let payload: AuthSummaryPayload = serde_json::from_value(value)?;
    Ok(payload.accounts)
}

fn mcp_report(env: &Env) -> Result<Value> {
    let mut command = Command::new(codex_session_binary(env)?);
    command.arg("mcp-report").arg("--json").arg("--all-states");
    run_capture_json(&mut command, "codex-session mcp-report")
}

fn janitor_status(env: &Env) -> Result<Value> {
    let mut command = Command::new(codex_session_binary(env)?);
    command.arg("janitor-status").arg("--json");
    run_capture_json(&mut command, "codex-session janitor-status")
}

fn runtime_health_report(env: &Env, mode: CleanupMode) -> RuntimeHealthReport {
    cdx_wrapper::runtime_health::inspect_runtime_health(&env.base_home, &env.root, mode)
        .unwrap_or_default()
}

fn emit_runtime_cleanup_notice(
    report: &RuntimeHealthReport,
    quiet: bool,
    json_output: bool,
    to_stderr: bool,
) {
    if quiet || json_output || !report.changed() {
        return;
    }
    let message = format!(
        "WARN  runtime-cleanup: killed {} stale group(s), pruned {} broken helper dir(s)",
        report.stale_groups_killed, report.broken_helper_dirs_pruned
    );
    if to_stderr {
        eprintln!("{message}");
    } else {
        println!("{message}");
    }
}

fn run_doctor_text(env: &Env) -> Result<()> {
    let payload = doctor_json(env)?;
    let visible_accounts = visible_account_names(env)?;
    let checks = payload
        .get("checks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let accounts = payload
        .get("accounts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut failures = 0usize;
    let mut warnings = 0usize;

    for check in &checks {
        let ok = check.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let label = check.get("label").and_then(Value::as_str).unwrap_or("-");
        let path = check.get("path").and_then(Value::as_str).unwrap_or("-");
        if ok {
            println!("OK    {label}: {path}");
        } else {
            failures += 1;
            println!("FAIL  {label}: missing {path}");
        }
    }

    if let Some(active) = payload.get("active_account").and_then(Value::as_str) {
        if active.is_empty() {
            println!("WARN  active-account: none recorded yet");
        } else if visible_accounts.iter().any(|account| account == active) {
            println!("OK    active-account: {active}");
        } else {
            println!("WARN  active-account: {active} (not a saved account anymore)");
        }
    }
    if let Some(touched) = payload.get("touched_account").and_then(Value::as_str)
        && !touched.is_empty()
    {
        if visible_accounts.iter().any(|account| account == touched) {
            println!("OK    touched-account: {touched}");
        } else {
            println!("WARN  touched-account: {touched} (not a saved account anymore)");
        }
    }

    for account in &accounts {
        let account_name = account
            .get("account")
            .and_then(Value::as_str)
            .unwrap_or("-");
        println!("INFO  account: {account_name}");
        let auth_ok = account
            .get("auth_ok")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let auth_path = account
            .get("auth_path")
            .and_then(Value::as_str)
            .unwrap_or("-");
        if auth_ok {
            println!("OK    auth: {auth_path}");
        } else {
            failures += 1;
            println!("FAIL  auth: missing {auth_path}");
        }
        if let Some(checks) = account.get("checks").and_then(Value::as_array) {
            for check in checks {
                let ok = check.get("ok").and_then(Value::as_bool).unwrap_or(false);
                let label = check.get("label").and_then(Value::as_str).unwrap_or("-");
                let path = check.get("path").and_then(Value::as_str).unwrap_or("-");
                let target = check.get("target").and_then(Value::as_str).unwrap_or("-");
                if ok {
                    println!("OK    {label}: {path} -> {target}");
                } else {
                    failures += 1;
                    println!("FAIL  {label}: {path} -> invalid (expected {target})");
                }
            }
        }
    }

    let runtime = payload.get("runtime").cloned().unwrap_or(Value::Null);
    let runtime_supported = runtime
        .get("supported")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if runtime_supported {
        let stale_groups = runtime
            .get("stale_groups_found")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let stale_processes = runtime
            .get("stale_processes_found")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let broken_dirs = runtime
            .get("broken_helper_dirs_found")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let remaining_groups = runtime
            .get("remaining_stale_groups")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if stale_groups > 0 || broken_dirs > 0 {
            warnings += 1;
            println!(
                "WARN  runtime: stale groups {stale_groups} · stale processes {stale_processes} · broken helper dirs {broken_dirs} · remaining {remaining_groups}"
            );
        } else {
            println!(
                "OK    runtime: stale groups {stale_groups} · stale processes {stale_processes} · broken helper dirs {broken_dirs}"
            );
        }
        if let Some(accounts) = runtime.get("affected_accounts").and_then(Value::as_array) {
            let labels = accounts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            if !labels.is_empty() {
                println!("INFO  runtime-accounts: {}", labels.join(", "));
            }
        }
        if let Some(root_pids) = runtime.get("stale_root_pids").and_then(Value::as_array) {
            let labels = root_pids
                .iter()
                .filter_map(Value::as_i64)
                .map(|pid| pid.to_string())
                .collect::<Vec<_>>();
            if !labels.is_empty() {
                println!("INFO  runtime-root-pids: {}", labels.join(", "));
            }
        }
    } else {
        println!("INFO  runtime: unsupported on this platform");
    }

    let mcp = payload.get("mcp").cloned().unwrap_or(Value::Null);
    let janitor = payload.get("mcp_janitor").cloned().unwrap_or(Value::Null);
    let stale = mcp
        .get("summary")
        .and_then(|summary| summary.get("by_state"))
        .and_then(|states| states.get("stale"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let candidate = mcp
        .get("summary")
        .and_then(|summary| summary.get("by_state"))
        .and_then(|states| states.get("candidate_stale"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let unmanaged = mcp
        .get("summary")
        .and_then(|summary| summary.get("unmanaged_server_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if stale > 0 || candidate > 0 || unmanaged > 0 {
        warnings += 1;
        println!("WARN  mcp: stale {stale} · candidate {candidate} · unmanaged {unmanaged}");
    } else {
        println!("OK    mcp: stale {stale} · candidate {candidate} · unmanaged {unmanaged}");
    }

    let supported = janitor
        .get("supported")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let installed = janitor
        .get("installed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let loaded = janitor
        .get("loaded")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let plist_path = janitor
        .get("plist_path")
        .and_then(Value::as_str)
        .unwrap_or("");
    if supported {
        let janitor_state = if loaded {
            "loaded"
        } else if installed {
            "installed"
        } else {
            "missing"
        };
        if loaded {
            println!("OK    mcp-janitor: {janitor_state} {plist_path}");
        } else {
            warnings += 1;
            println!("WARN  mcp-janitor: {janitor_state} {plist_path}");
        }
    } else {
        println!("INFO  mcp-janitor: unsupported on this platform");
    }
    if let Some(log_path) = janitor.get("log_path").and_then(Value::as_str)
        && !log_path.is_empty()
    {
        println!("INFO  mcp-janitor-log: {log_path}");
    }
    if let Some(last_periodic) = mcp.get("last_periodic_run").and_then(Value::as_str)
        && !last_periodic.is_empty()
    {
        println!("INFO  mcp-last-periodic-run: {last_periodic}");
    }
    if let Some(unmanaged_servers) = mcp.get("unmanaged_servers").and_then(Value::as_array) {
        for server in unmanaged_servers {
            let name = server.get("name").and_then(Value::as_str).unwrap_or("-");
            let command = server.get("command").and_then(Value::as_str).unwrap_or("-");
            println!("WARN  unmanaged-local-mcp: {name} ({command})");
        }
    }

    if failures == 0 && warnings == 0 {
        println!("OK    doctor: all checks passed");
    } else if failures == 0 {
        println!("WARN  doctor: 0 failures, {warnings} warning(s)");
    } else {
        println!("FAIL  doctor: {failures} check(s) failed");
        bail!("doctor failed");
    }
    Ok(())
}

fn doctor_json(env: &Env) -> Result<Value> {
    let runtime = runtime_health_report(env, CleanupMode::Observe);
    let checks = vec![
        json!({"label":"accounts-root","ok":env.root.exists(),"path":env.root}),
        json!({"label":"global-codex-dir","ok":env.global_codex_dir.exists(),"path":env.global_codex_dir}),
        json!({"label":"global-config","ok":env.global_config_file.exists(),"path":env.global_config_file}),
        json!({"label":"global-agents","ok":env.global_agents_file.exists(),"path":env.global_agents_file}),
        json!({"label":"global-history","ok":env.global_history_file.exists(),"path":env.global_history_file}),
        json!({"label":"global-session-index","ok":env.global_session_index_file.exists(),"path":env.global_session_index_file}),
        json!({"label":"global-state-sqlite","ok":env.global_state_sqlite_file.exists(),"path":env.global_state_sqlite_file}),
    ];

    let mut accounts = Vec::new();
    for account in list_accounts(env)? {
        let codex_dir = env.codex_dir(&account);
        let auth_path = env.auth_file(&account);
        let checks = vec![
            link_check(
                "config",
                &codex_dir.join("config.toml"),
                &env.global_config_file,
            ),
            link_check(
                "agents",
                &codex_dir.join("AGENTS.md"),
                &env.global_agents_file,
            ),
            link_check(
                "history",
                &codex_dir.join("history.jsonl"),
                &env.global_history_file,
            ),
            link_check(
                "session-index",
                &codex_dir.join("session_index.jsonl"),
                &env.global_session_index_file,
            ),
            link_check(
                "sessions",
                &codex_dir.join("sessions"),
                &env.global_sessions_dir,
            ),
            link_check("log", &codex_dir.join("log"), &env.global_log_dir),
            link_check(
                "shell-snapshots",
                &codex_dir.join("shell_snapshots"),
                &env.global_shell_snapshots_dir,
            ),
            link_check(
                "sqlite-dir",
                &codex_dir.join("sqlite"),
                &env.global_sqlite_dir,
            ),
            link_check(
                "state-sqlite",
                &codex_dir.join("state_5.sqlite"),
                &env.global_state_sqlite_file,
            ),
            link_check("cache", &codex_dir.join("cache"), &env.global_cache_dir),
            link_check("tmp", &codex_dir.join("tmp"), &env.global_tmp_dir),
        ];
        accounts.push(json!({
            "account": account,
            "auth_ok": auth_path.exists(),
            "auth_path": auth_path,
            "checks": checks,
        }));
    }

    Ok(json!({
        "ok": checks.iter().all(|item| item.get("ok").and_then(Value::as_bool).unwrap_or(false))
            && accounts.iter().all(|account|
                account.get("auth_ok").and_then(Value::as_bool).unwrap_or(false)
                && account.get("checks").and_then(Value::as_array).map(|checks|
                    checks.iter().all(|check| check.get("ok").and_then(Value::as_bool).unwrap_or(false))
                ).unwrap_or(true)
            ),
        "active_account": active_account(env).unwrap_or_default(),
        "touched_account": touched_account(env).unwrap_or_default(),
        "checks": checks,
        "accounts": accounts,
        "runtime": runtime,
        "mcp": mcp_report(env)?,
        "mcp_janitor": janitor_status(env)?,
    }))
}

fn link_check(label: &str, path: &Path, target: &Path) -> Value {
    let ok = read_link_target(path)
        .map(|actual| actual == target)
        .unwrap_or(false);
    json!({
        "label": label,
        "ok": ok,
        "path": path,
        "target": target,
    })
}

fn run_audit(env: &Env) -> Result<()> {
    let runtime = runtime_health_report(env, CleanupMode::Observe);
    let auth_rows = auth_summary_rows(env)?;
    let auth_map = auth_rows
        .into_iter()
        .map(|row| (row.account.clone(), row))
        .collect::<std::collections::BTreeMap<_, _>>();
    let report_value = mcp_report(env)?;
    let report: McpReportPayload = serde_json::from_value(report_value).unwrap_or_default();
    let (count, last) = session_summary(env)?;
    println!(
        "label\temail\tnote\thas_auth\tlogged_in\tcodex_starts\tauth_health\tlineage_risk\towner_machine\tfresh_here\thot\tmcp_stale\tmcp_candidate\tmcp_rss_mb\tsessions\tlast_session\truntime_health"
    );
    for account in visible_account_names(env)? {
        let meta = read_metadata(&env.metadata_file(&account));
        let auth = auth_map.get(&account).cloned().unwrap_or_default();
        let has_auth = if env.auth_file(&account).exists() {
            "yes"
        } else {
            "no"
        };
        let codex_starts = command_ok(codex_env_command(env, &account)?.arg("--version"))?;
        let logged_in =
            command_logged_in(codex_env_command(env, &account)?.arg("login").arg("status"))?;
        let account_metrics = report
            .summary
            .accounts
            .get(&account)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let stale = account_metrics
            .get("stale")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let candidate = account_metrics
            .get("candidate_stale")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let rss_mb = account_metrics
            .get("rss_kb")
            .and_then(Value::as_f64)
            .map(|value| value / 1024.0)
            .unwrap_or(0.0);
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{rss_mb:.1}\t{}\t{}\t{}",
            if meta.label.is_empty() {
                &account
            } else {
                &meta.label
            },
            meta.email,
            meta.note,
            has_auth,
            yes_no(logged_in),
            yes_no(codex_starts),
            auth.status.unwrap_or_else(|| "-".to_string()),
            if auth.lineage_risk.is_empty() {
                "-".to_string()
            } else {
                auth.lineage_risk
            },
            if auth.owner_machine.is_empty() {
                "-".to_string()
            } else {
                auth.owner_machine
            },
            yes_no(auth.fresh_here),
            yes_no(auth.hot),
            stale,
            candidate,
            count,
            last,
            runtime.status_for_account(&account)
        );
    }
    Ok(())
}

fn command_ok(command: &mut Command) -> Result<bool> {
    Ok(command.output()?.status.success())
}

fn command_logged_in(command: &mut Command) -> Result<bool> {
    let output = command.output()?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(text.to_ascii_lowercase().contains("logged in"))
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UsageSummary {
    total: usize,
    usable: usize,
    stopped: usize,
    blocked: usize,
    active: usize,
    touched: usize,
    live_processes: u64,
}

fn usage_summary_from_rows(rows: &[AccountRecord]) -> UsageSummary {
    UsageSummary {
        total: rows.len(),
        usable: rows.iter().filter(|row| row.quota_state == "OK").count(),
        stopped: rows.iter().filter(|row| row.quota_state == "STOP").count(),
        blocked: rows
            .iter()
            .filter(|row| !row.route_blocked_reason.trim().is_empty())
            .count(),
        active: rows.iter().filter(|row| row.active).count(),
        touched: rows.iter().filter(|row| row.touched).count(),
        live_processes: rows.iter().map(|row| row.live_codex_processes).sum(),
    }
}

fn render_usage_summary_text(rows: &[AccountRecord]) -> String {
    let summary = usage_summary_from_rows(rows);
    let mut lines = vec![
        "[AI usage]".to_string(),
        format!(
            "CODX · live local/app-server · usable {}/{} · stop {} · blocked {} · active {} · touched {} · live {}",
            summary.usable,
            summary.total,
            summary.stopped,
            summary.blocked,
            summary.active,
            summary.touched,
            summary.live_processes
        ),
    ];

    for row in rows {
        lines.push(format!(
            "{} | {} | {} | {} | {}",
            row.account,
            if row.last_known_plan_type.trim().is_empty() {
                "-"
            } else {
                row.last_known_plan_type.as_str()
            },
            if row.quota_state.trim().is_empty() {
                "-"
            } else {
                row.quota_state.as_str()
            },
            if row.quota_5h.trim().is_empty() {
                "-"
            } else {
                row.quota_5h.as_str()
            },
            if row.quota_7d.trim().is_empty() {
                "-"
            } else {
                row.quota_7d.as_str()
            }
        ));
    }

    lines.join("\n")
}

fn run_quota(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let quota_bin = quota_tool()
        .ok_or_else(|| anyhow!("codex quota tool not configured; set CODEX_QUOTA_TOOL"))?;
    if !quota_bin.exists() {
        bail!(
            "codex quota tool not found or not executable: {}",
            quota_bin.display()
        );
    }
    let mut mode = "selected".to_string();
    let mut email_filters: Vec<String> = Vec::new();
    let mut passthrough: Vec<OsString> = Vec::new();
    let mut iter = args.into_iter().peekable();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy().to_string();
        match text.as_str() {
            "--all" => mode = "all".to_string(),
            "--active" => mode = "active".to_string(),
            "--touched" => mode = "touched".to_string(),
            "--json"
            | "--watch"
            | "--active-only"
            | "--local-only"
            | "--interval"
            | "--warn-primary-below"
            | "--warn-secondary-below"
            | "--base-url"
            | "--management-key"
            | "--auth-dir"
            | "--" => {
                passthrough.push(OsString::from(text));
                passthrough.extend(iter);
                break;
            }
            value if value.starts_with('-') => {
                passthrough.push(OsString::from(value));
                passthrough.extend(iter);
                break;
            }
            account => {
                let resolved = resolve_account(env, account)?;
                let meta = read_metadata(&env.metadata_file(&resolved));
                if meta.email.is_empty() {
                    bail!("saved account has no email metadata: {resolved}");
                }
                email_filters.push(meta.email);
            }
        }
    }

    if email_filters.is_empty() {
        match mode.as_str() {
            "all" => {}
            "active" => {
                let resolved =
                    active_account(env).ok_or_else(|| anyhow!("no active account recorded yet"))?;
                let meta = read_metadata(&env.metadata_file(&resolved));
                if meta.email.is_empty() {
                    bail!("active account has no email metadata: {resolved}");
                }
                email_filters.push(meta.email);
            }
            "touched" => {
                let resolved = touched_account(env)
                    .ok_or_else(|| anyhow!("no touched account recorded yet"))?;
                let meta = read_metadata(&env.metadata_file(&resolved));
                if meta.email.is_empty() {
                    bail!("touched account has no email metadata: {resolved}");
                }
                email_filters.push(meta.email);
            }
            _ => {
                if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
                    return fallback_to_legacy(
                        env,
                        std::iter::once(OsString::from("quota"))
                            .chain(passthrough)
                            .collect(),
                    );
                }
                let status = Command::new(&quota_bin)
                    .arg("--active-only")
                    .args(&passthrough)
                    .status()?;
                return Ok(exit_code(status.code()));
            }
        }
    }

    let mut command = Command::new(&quota_bin);
    if mode != "all" {
        for email in email_filters {
            command.arg("--account").arg(email);
        }
    }
    let status = command.args(&passthrough).status()?;
    Ok(exit_code(status.code()))
}

fn run_usage(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let wants_json = args.iter().any(|arg| arg == "--json");
    let wants_passthrough = args
        .iter()
        .any(|arg| !matches!(arg.to_string_lossy().as_ref(), "--json"));

    if !wants_passthrough {
        let rows = account_records(env)?;
        if wants_json {
            println!("{}", serde_json::to_string_pretty(&rows)?);
        } else {
            println!("{}", render_usage_summary_text(&rows));
        }
        return Ok(ExitCode::SUCCESS);
    }

    let live = args.first().map(|arg| arg == "--live").unwrap_or(false);
    let usage_bin = usage_tool(live).ok_or_else(|| {
        if live {
            anyhow!("live usage tool not configured; set AI_USAGE_LIVE_TOOL")
        } else {
            anyhow!("usage tool not configured; set AI_USAGE_TOOL")
        }
    })?;
    if !usage_bin.exists() {
        bail!(
            "ai usage tool not found or not executable: {}",
            usage_bin.display()
        );
    }
    let status = if live {
        let remaining = if args.len() > 1 { &args[1..] } else { &[] };
        if remaining.is_empty() {
            Command::new(&usage_bin).arg("5").status()?
        } else {
            Command::new(&usage_bin).args(remaining).status()?
        }
    } else {
        Command::new(&usage_bin).args(&args).status()?
    };
    Ok(exit_code(status.code()))
}

fn run_session_passthrough(env: &Env, subcommand: &str, args: Vec<OsString>) -> Result<ExitCode> {
    let status = Command::new(codex_session_binary(env)?)
        .arg(subcommand)
        .args(args)
        .status()?;
    Ok(exit_code(status.code()))
}

fn run_cleanup(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let quiet = args.iter().any(|arg| arg == "--quiet");
    let json_output = args.iter().any(|arg| arg == "--json");
    if env.root.exists() {
        for entry in fs::read_dir(&env.root)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && entry.file_name().to_string_lossy().starts_with(".pending.")
            {
                fs::remove_dir_all(entry.path())?;
            }
        }
    }
    let runtime = runtime_health_report(env, CleanupMode::Mutate);
    emit_runtime_cleanup_notice(&runtime, quiet, json_output, false);
    run_session_passthrough(env, "cleanup-stale-mcp", args)
}

fn run_runtime_cleanup(env: &Env, quiet: bool) -> Result<()> {
    let runtime = runtime_health_report(env, CleanupMode::Mutate);
    emit_runtime_cleanup_notice(&runtime, quiet, false, true);
    Ok(())
}

fn set_favorite(env: &Env, account: &str, mode: &str) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    let current = read_metadata(&env.metadata_file(&resolved)).favorite;
    let next = match mode {
        "on" | "yes" | "true" | "1" => true,
        "off" | "no" | "false" | "0" => false,
        "toggle" => !current,
        _ => bail!("usage: codex-account favorite <account> [on|off|toggle]"),
    };
    set_metadata_value(
        env,
        &resolved,
        "favorite",
        Value::String(if next { "yes" } else { "" }.to_string()),
    )?;
    if next {
        println!("Favorited {}", display_name(env, &resolved)?);
    } else {
        println!("Unfavorited {}", display_name(env, &resolved)?);
    }
    Ok(())
}

fn set_label(env: &Env, account: &str, label: &str) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    set_metadata_value(env, &resolved, "label", Value::String(label.to_string()))?;
    println!("Renamed {resolved} -> {label}");
    Ok(())
}

fn set_note(env: &Env, account: &str, note: String) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    set_metadata_value(env, &resolved, "note", Value::String(note))?;
    println!("Updated note for {}", display_name(env, &resolved)?);
    Ok(())
}

fn run_status(env: &Env, account: &str) -> Result<ExitCode> {
    let resolved = match resolve_account(env, account) {
        Ok(resolved) => resolved,
        Err(resolve_err) => {
            if let Some(proxy_account) = find_cliproxy_usage_account(env, account) {
                let state = cliproxy_state(&proxy_account);
                let five = cliproxy_window_remaining(&proxy_account.quota.primary_window);
                let seven = cliproxy_window_remaining(&proxy_account.quota.secondary_window);
                let plan = cliproxy_plan_type(&proxy_account);
                let alerts = if proxy_account.alerts.is_empty() {
                    "-".to_string()
                } else {
                    proxy_account.alerts.join(",")
                };
                println!(
                    "proxy-status: {} | state {} | 5h {} | 7d {} | plan {} | alerts {}",
                    proxy_account.source_account,
                    state,
                    if five >= 0 {
                        format!("{five}%")
                    } else {
                        "-".to_string()
                    },
                    if seven >= 0 {
                        format!("{seven}%")
                    } else {
                        "-".to_string()
                    },
                    if plan.is_empty() {
                        "-".to_string()
                    } else {
                        plan
                    },
                    alerts
                );
                return Ok(ExitCode::SUCCESS);
            }
            return Err(resolve_err);
        }
    };
    let status = codex_env_command(env, &resolved)?
        .arg("login")
        .arg("status")
        .status()?;
    Ok(exit_code(status.code()))
}

fn latest_marker(env: &Env) -> Result<String> {
    let output = Command::new(codex_session_binary(env)?)
        .arg("latest-marker")
        .output()?;
    if !output.status.success() {
        return Ok(String::new());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn queue_post_run(
    env: &Env,
    account: &str,
    before_marker: &str,
    explicit_session_id: &str,
) -> Result<()> {
    let mut command = Command::new(codex_session_binary(env)?);
    command
        .arg("queue-post-run")
        .arg(account)
        .arg(before_marker)
        .arg(explicit_session_id);
    let _ = command.status()?;
    Ok(())
}

fn run_codex_command(
    env: &Env,
    account: &str,
    explicit_session_id: Option<&str>,
    remember_active: bool,
    args: &[OsString],
) -> Result<ExitCode> {
    let resolved = resolve_account(env, account)?;
    if args
        .first()
        .is_some_and(|arg| arg.to_string_lossy().as_ref() == "app-server")
    {
        return run_app_server_command(env, &resolved, remember_active, args);
    }
    if remember_active {
        set_marker(&env.active_account_file, &resolved)?;
    }
    set_marker(&env.touched_account_file, &resolved)?;
    let _ = touch_routing_memory_on_launch(env, &resolved);
    let _ = maybe_start_runtime_cleanup(env, "launch");
    let _ = run_session_passthrough(env, "canonicalize-rollout-paths", Vec::<OsString>::new())?;
    let _ = run_session_passthrough(
        env,
        "cleanup-stale-mcp",
        vec![
            OsString::from("--quiet"),
            OsString::from("--trigger-source"),
            OsString::from("launch"),
        ],
    )?;
    let before_marker = latest_marker(env)?;
    let status = codex_env_command(env, &resolved)?.args(args).status()?;
    mark_account_used(env, &resolved)?;
    let _ = update_routing_memory_for_exit_code(env, &resolved, status.code());
    queue_post_run(
        env,
        &resolved,
        &before_marker,
        explicit_session_id.unwrap_or_default(),
    )?;
    Ok(exit_code(status.code()))
}

fn prepare_account_launch(env: &Env, account: &str, remember_active: bool) -> Result<()> {
    if remember_active {
        set_marker(&env.active_account_file, account)?;
    }
    set_marker(&env.touched_account_file, account)?;
    let _ = touch_routing_memory_on_launch(env, account);
    let _ = maybe_start_runtime_cleanup(env, "launch");
    let _ = run_session_passthrough(env, "canonicalize-rollout-paths", Vec::<OsString>::new())?;
    let _ = run_session_passthrough(
        env,
        "cleanup-stale-mcp",
        vec![
            OsString::from("--quiet"),
            OsString::from("--trigger-source"),
            OsString::from("launch"),
        ],
    )?;
    Ok(())
}

fn finish_account_launch(env: &Env, account: &str) -> Result<()> {
    mark_account_used(env, account)
}

fn run_app_server_command(
    env: &Env,
    account: &str,
    remember_active: bool,
    args: &[OsString],
) -> Result<ExitCode> {
    prepare_account_launch(env, account, remember_active)?;
    let probe = refresh_app_server_probe(env, account).ok();
    let ws_bridge = app_server_ws_bridge_config(args)?;
    let transport = if ws_bridge.is_some() {
        "ws".to_string()
    } else {
        app_server_transport(args)
    };
    let listen_url = app_server_listen_url(args);
    let instance_id = format!(
        "{}-{}",
        account,
        chrono::Utc::now().format("%Y%m%dT%H%M%SZ")
    );
    let ledger = Arc::new(Mutex::new(initial_instance_ledger(
        env,
        account,
        &instance_id,
        &transport,
        listen_url.clone(),
        probe.as_ref(),
    )?));
    if ws_bridge.is_some() {
        let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
        guard.pid = Some(std::process::id());
        guard.coverage = "listener".to_string();
        guard.updated_at = now_rfc3339();
    }
    persist_instance_ledger(env, &ledger)?;

    let code = if let Some(ws_bridge) = ws_bridge.as_ref() {
        run_websocket_app_server(env, account, args, &ledger, ws_bridge)?
    } else if transport == "stdio" {
        run_stdio_app_server(env, account, args, &ledger)?
    } else {
        run_passthrough_app_server(env, account, args, &ledger)?
    };

    {
        let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
        guard.updated_at = now_rfc3339();
        guard.exited_at = Some(now_rfc3339());
    }
    persist_instance_ledger(env, &ledger)?;
    finish_account_launch(env, account)?;
    let _ = refresh_app_server_probe(env, account);
    Ok(code)
}

fn run_websocket_app_server(
    env: &Env,
    account: &str,
    args: &[OsString],
    parent_ledger: &Arc<Mutex<AppServerInstanceLedger>>,
    config: &AppServerWsBridgeConfig,
) -> Result<ExitCode> {
    let listener = TcpListener::bind(&config.bind_target)
        .with_context(|| format!("failed to bind websocket listener at {}", config.listen_url))?;
    let listener_instance_id = parent_ledger
        .lock()
        .expect("app-server ledger lock poisoned")
        .instance_id
        .clone();
    let connection_counter = AtomicU64::new(1);

    loop {
        let (stream, _) = listener.accept()?;
        let connection_id = connection_counter.fetch_add(1, Ordering::Relaxed);
        let connection_instance_id = format!("{listener_instance_id}-conn-{connection_id}");
        let connection_ledger = Arc::new(Mutex::new(initial_instance_ledger(
            env,
            account,
            &connection_instance_id,
            "ws",
            Some(config.listen_url.clone()),
            None,
        )?));
        {
            let mut guard = connection_ledger
                .lock()
                .expect("app-server ledger lock poisoned");
            guard.coverage = "telemetry".to_string();
        }
        persist_instance_ledger(env, &connection_ledger)?;

        let env_for_client = env.clone();
        let account_for_client = account.to_string();
        let args_for_client = args.to_vec();
        let config_for_client = config.clone();
        let ledger_for_client = Arc::clone(&connection_ledger);
        thread::spawn(move || {
            let result = handle_websocket_connection(
                &env_for_client,
                &account_for_client,
                &args_for_client,
                &config_for_client,
                &ledger_for_client,
                stream,
            );
            let mut guard = ledger_for_client
                .lock()
                .expect("app-server ledger lock poisoned");
            guard.updated_at = now_rfc3339();
            guard.exited_at = Some(now_rfc3339());
            if let Err(err) = result {
                guard.coverage = "err".to_string();
                let _ = err;
            }
            drop(guard);
            let _ = persist_instance_ledger(&env_for_client, &ledger_for_client);
        });
    }
}

fn run_stdio_app_server(
    env: &Env,
    account: &str,
    args: &[OsString],
    ledger: &Arc<Mutex<AppServerInstanceLedger>>,
) -> Result<ExitCode> {
    let mut child = codex_env_command(env, account)?
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to start codex app-server for {account}"))?;

    {
        let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
        guard.pid = Some(child.id());
        guard.updated_at = now_rfc3339();
    }
    persist_instance_ledger(env, ledger)?;

    let mut child_stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("missing child stdin"))?;
    let child_stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("missing child stdout"))?;
    let child_stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("missing child stderr"))?;
    let ledger_for_stdout = Arc::clone(ledger);
    let base_home = env.base_home.clone();

    let stdout_thread = thread::spawn(move || -> Result<()> {
        let mut reader = BufReader::new(child_stdout);
        let mut line = String::new();
        let stdout = std::io::stdout();
        let mut handle = stdout.lock();
        loop {
            line.clear();
            let read = reader.read_line(&mut line)?;
            if read == 0 {
                break;
            }
            if let Ok(message) = serde_json::from_str::<Value>(line.trim_end()) {
                update_ledger_from_server_message(&ledger_for_stdout, &message);
                let path = instance_path(
                    &base_home,
                    &ledger_for_stdout
                        .lock()
                        .expect("app-server ledger lock poisoned")
                        .instance_id,
                );
                let snapshot = ledger_for_stdout
                    .lock()
                    .expect("app-server ledger lock poisoned")
                    .clone();
                let _ = write_instance(&path, &snapshot);
            }
            handle.write_all(line.as_bytes())?;
            handle.flush()?;
        }
        Ok(())
    });

    let stderr_thread = thread::spawn(move || -> Result<()> {
        let mut reader = BufReader::new(child_stderr);
        let mut line = String::new();
        let stderr = std::io::stderr();
        let mut handle = stderr.lock();
        loop {
            line.clear();
            let read = reader.read_line(&mut line)?;
            if read == 0 {
                break;
            }
            handle.write_all(line.as_bytes())?;
            handle.flush()?;
        }
        Ok(())
    });

    let stdin_result = std::io::copy(&mut std::io::stdin().lock(), &mut child_stdin);
    drop(child_stdin);
    let status = child.wait()?;
    let _ = stdin_result;
    let _ = stdout_thread.join();
    let _ = stderr_thread.join();
    Ok(exit_code(status.code()))
}

fn run_passthrough_app_server(
    env: &Env,
    account: &str,
    args: &[OsString],
    ledger: &Arc<Mutex<AppServerInstanceLedger>>,
) -> Result<ExitCode> {
    {
        let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
        guard.coverage = "launch-only".to_string();
    }
    persist_instance_ledger(env, ledger)?;
    let status = codex_env_command(env, account)?.args(args).status()?;
    Ok(exit_code(status.code()))
}

#[allow(clippy::result_large_err)]
fn handle_websocket_connection(
    env: &Env,
    account: &str,
    args: &[OsString],
    config: &AppServerWsBridgeConfig,
    ledger: &Arc<Mutex<AppServerInstanceLedger>>,
    stream: std::net::TcpStream,
) -> Result<()> {
    let mut websocket = accept_hdr(stream, |request: &WsRequest, response: WsResponse| {
        authorize_websocket_request(request, response, &config.auth)
    })
    .map_err(|err| anyhow!("failed to complete websocket handshake: {err}"))?;
    websocket.get_mut().set_nonblocking(true)?;

    let child_args = rewrite_app_server_args_for_stdio(args);
    let mut child = codex_env_command(env, account)?
        .args(&child_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to start codex app-server for {account}"))?;

    {
        let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
        guard.pid = Some(child.id());
        guard.updated_at = now_rfc3339();
    }
    persist_instance_ledger(env, ledger)?;

    let mut child_stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("missing child stdin"))?;
    let child_stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("missing child stdout"))?;
    let child_stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("missing child stderr"))?;
    let (stdout_tx, stdout_rx) = mpsc::channel::<String>();
    let stdout_thread = thread::spawn(move || -> Result<()> {
        let mut reader = BufReader::new(child_stdout);
        let mut line = String::new();
        loop {
            line.clear();
            let read = reader.read_line(&mut line)?;
            if read == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if stdout_tx.send(trimmed.to_string()).is_err() {
                break;
            }
        }
        Ok(())
    });

    let stderr_thread = thread::spawn(move || -> Result<()> {
        let mut reader = BufReader::new(child_stderr);
        let mut line = String::new();
        let stderr = std::io::stderr();
        let mut handle = stderr.lock();
        loop {
            line.clear();
            let read = reader.read_line(&mut line)?;
            if read == 0 {
                break;
            }
            handle.write_all(line.as_bytes())?;
            handle.flush()?;
        }
        Ok(())
    });

    let mut child_exited = false;
    let mut pending_requests = std::collections::BTreeMap::<String, String>::new();
    let mut sideband_seeded = false;
    loop {
        loop {
            match stdout_rx.try_recv() {
                Ok(message) => {
                    let mut forward_to_client = true;
                    if let Ok(value) = serde_json::from_str::<Value>(&message) {
                        if value.get("method").is_some() && value.get("id").is_none() {
                            update_ledger_from_server_message(ledger, &value);
                            persist_instance_ledger(env, ledger)?;
                        } else if let Some(method) = update_ledger_from_server_response(
                            ledger,
                            &value,
                            &mut pending_requests,
                        ) {
                            persist_instance_ledger(env, ledger)?;
                            if method == "initialize" && !sideband_seeded {
                                send_sideband_request(
                                    &mut child_stdin,
                                    &mut pending_requests,
                                    "cdx-wrapper:account/read",
                                    "account/read",
                                    json!({ "refreshToken": false }),
                                )?;
                                send_sideband_request(
                                    &mut child_stdin,
                                    &mut pending_requests,
                                    "cdx-wrapper:rateLimits/read",
                                    "account/rateLimits/read",
                                    json!({}),
                                )?;
                                send_sideband_request(
                                    &mut child_stdin,
                                    &mut pending_requests,
                                    "cdx-wrapper:thread/list",
                                    "thread/list",
                                    json!({
                                        "limit": 50,
                                        "archived": false,
                                        "sourceKinds": ["appServer"]
                                    }),
                                )?;
                                sideband_seeded = true;
                            }
                            if request_id_key(value.get("id"))
                                .is_some_and(|id| id.starts_with("s:cdx-wrapper:"))
                            {
                                forward_to_client = false;
                            }
                        }
                    }
                    if forward_to_client {
                        websocket
                            .send(WsMessage::Text(message))
                            .map_err(|err| anyhow!("failed to send websocket frame: {err}"))?;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    child_exited = true;
                    break;
                }
            }
        }

        match websocket.read() {
            Ok(WsMessage::Text(text)) => {
                if let Ok(message) = serde_json::from_str::<Value>(&text) {
                    register_pending_request(&mut pending_requests, &message);
                }
                child_stdin.write_all(text.as_bytes())?;
                child_stdin.write_all(b"\n")?;
                child_stdin.flush()?;
            }
            Ok(WsMessage::Binary(_)) => {
                let _ = websocket.close(None);
                break;
            }
            Ok(WsMessage::Ping(payload)) => {
                websocket
                    .send(WsMessage::Pong(payload))
                    .map_err(|err| anyhow!("failed to send websocket pong: {err}"))?;
            }
            Ok(WsMessage::Pong(_)) => {}
            Ok(WsMessage::Close(frame)) => {
                let _ = websocket.close(frame);
                break;
            }
            Ok(WsMessage::Frame(_)) => {}
            Err(WsError::ConnectionClosed | WsError::AlreadyClosed) => break,
            Err(WsError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(err) => return Err(anyhow!("websocket bridge error: {err}")),
        }

        if child_exited {
            break;
        }
        if let Some(_status) = child.try_wait()? {
            break;
        }
        thread::sleep(std::time::Duration::from_millis(10));
    }

    drop(child_stdin);
    let _ = child.kill();
    let _ = child.wait();
    let _ = stdout_thread.join();
    let _ = stderr_thread.join();
    Ok(())
}

fn send_sideband_request(
    child_stdin: &mut ChildStdin,
    pending_requests: &mut std::collections::BTreeMap<String, String>,
    id: &str,
    method: &str,
    params: Value,
) -> Result<()> {
    let payload = json!({
        "id": id,
        "method": method,
        "params": params,
    });
    pending_requests.insert(format!("s:{id}"), method.to_string());
    child_stdin.write_all(serde_json::to_string(&payload)?.as_bytes())?;
    child_stdin.write_all(b"\n")?;
    child_stdin.flush()?;
    Ok(())
}

fn app_server_ws_bridge_config(args: &[OsString]) -> Result<Option<AppServerWsBridgeConfig>> {
    let Some(listen_url) = app_server_listen_url(args) else {
        return Ok(None);
    };
    if !listen_url.starts_with("ws://") {
        return Ok(None);
    }

    let endpoint = listen_url.trim_start_matches("ws://");
    let host_port = if let Some((host_port, suffix)) = endpoint.split_once('/') {
        if suffix.is_empty() {
            host_port
        } else {
            bail!("cdx-wrapper websocket bridge only supports ws://host:port listeners");
        }
    } else {
        endpoint
    };
    if host_port.is_empty() {
        bail!("missing websocket bind target in {listen_url}");
    }
    let bind_target = host_port.to_string();

    let resolved_addrs: Vec<_> = host_port
        .to_socket_addrs()
        .with_context(|| format!("failed to resolve websocket listener {listen_url}"))?
        .collect();
    if resolved_addrs.is_empty() {
        bail!("failed to resolve websocket listener {listen_url}");
    }
    let mut ws_auth: Option<String> = None;
    let mut ws_token_file: Option<PathBuf> = None;
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        if let Some(value) = text.strip_prefix("--ws-auth=") {
            ws_auth = Some(value.to_string());
            continue;
        }
        if text == "--ws-auth" {
            ws_auth = iter.next().map(|value| value.to_string_lossy().to_string());
            continue;
        }
        if let Some(value) = text.strip_prefix("--ws-token-file=") {
            ws_token_file = Some(PathBuf::from(value));
            continue;
        }
        if text == "--ws-token-file" {
            ws_token_file = iter.next().map(PathBuf::from);
        }
    }

    let auth = match ws_auth.as_deref() {
        None => bail!(
            "cdx-wrapper websocket bridge requires --ws-auth capability-token for websocket listeners"
        ),
        Some("capability-token") => {
            let token_path = ws_token_file
                .ok_or_else(|| anyhow!("--ws-auth capability-token requires --ws-token-file"))?;
            let token = fs::read_to_string(&token_path)
                .with_context(|| format!("failed to read {}", token_path.display()))?;
            let token = token.trim().to_string();
            if token.is_empty() {
                bail!("websocket capability token file is empty");
            }
            AppServerWsAuth::CapabilityToken { token }
        }
        Some("signed-bearer-token") => {
            bail!(
                "cdx-wrapper websocket bridge does not support --ws-auth signed-bearer-token yet"
            );
        }
        Some(mode) => bail!("unsupported websocket auth mode: {mode}"),
    };

    Ok(Some(AppServerWsBridgeConfig {
        listen_url,
        bind_target,
        auth,
    }))
}

fn rewrite_app_server_args_for_stdio(args: &[OsString]) -> Vec<OsString> {
    let mut rewritten = Vec::new();
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        if text == "--listen" {
            let _ = iter.next();
            rewritten.push(OsString::from("--listen"));
            rewritten.push(OsString::from("stdio://"));
            continue;
        }
        if text.starts_with("--listen=") {
            rewritten.push(OsString::from("--listen=stdio://"));
            continue;
        }
        if text == "--ws-auth"
            || text == "--ws-token-file"
            || text == "--ws-shared-secret-file"
            || text == "--ws-issuer"
            || text == "--ws-audience"
            || text == "--ws-max-clock-skew-seconds"
        {
            let _ = iter.next();
            continue;
        }
        if text.starts_with("--ws-auth=")
            || text.starts_with("--ws-token-file=")
            || text.starts_with("--ws-shared-secret-file=")
            || text.starts_with("--ws-issuer=")
            || text.starts_with("--ws-audience=")
            || text.starts_with("--ws-max-clock-skew-seconds=")
        {
            continue;
        }
        rewritten.push(arg.clone());
    }
    rewritten
}

#[allow(clippy::result_large_err)]
fn authorize_websocket_request(
    request: &WsRequest,
    response: WsResponse,
    auth: &AppServerWsAuth,
) -> std::result::Result<WsResponse, ErrorResponse> {
    match auth {
        AppServerWsAuth::CapabilityToken { token } => {
            let provided = request
                .headers()
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(str::trim);
            if provided == Some(token.as_str()) {
                Ok(response)
            } else {
                let mut response =
                    ErrorResponse::new(Some("missing or invalid bearer token".to_string()));
                *response.status_mut() = StatusCode::UNAUTHORIZED;
                response.headers_mut().insert(
                    "content-type",
                    HeaderValue::from_static("text/plain; charset=utf-8"),
                );
                Err(response)
            }
        }
    }
}

fn register_pending_request(
    pending_requests: &mut std::collections::BTreeMap<String, String>,
    message: &Value,
) {
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return;
    };
    let Some(id) = request_id_key(message.get("id")) else {
        return;
    };
    pending_requests.insert(id, method.to_string());
}

fn request_id_key(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(format!("s:{text}")),
        Value::Number(number) => {
            if let Some(value) = number.as_u64() {
                Some(format!("n:{value}"))
            } else {
                number.as_i64().map(|value| format!("i:{value}"))
            }
        }
        _ => None,
    }
}

fn update_ledger_from_server_response(
    ledger: &Arc<Mutex<AppServerInstanceLedger>>,
    message: &Value,
    pending_requests: &mut std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let id = request_id_key(message.get("id"))?;
    let method = pending_requests.remove(&id)?;
    if message.get("error").is_some() {
        return Some(method);
    }
    let result = message.get("result").cloned().unwrap_or(Value::Null);
    let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
    match method.as_str() {
        "account/read" => {
            if let Some(account) = parse_account_snapshot(result.get("account")) {
                guard.account = Some(account);
            }
        }
        "account/rateLimits/read" => {
            guard.rate_limits = parse_rate_limits_snapshot(result.get("rateLimits"));
            guard.rate_limits_by_limit_id =
                parse_rate_limits_map(result.get("rateLimitsByLimitId"));
        }
        "thread/list" => {
            guard.threads = parse_thread_list(result.get("data"));
            guard.thread_count = guard.threads.len() as u64;
            guard.total_tokens = guard.threads.iter().map(|thread| thread.total_tokens).sum();
        }
        _ => {}
    }
    guard.updated_at = now_rfc3339();
    Some(method)
}

#[derive(Clone, Debug, Default, Serialize)]
struct AppServerUsageAccountRow {
    account: String,
    label: String,
    email: String,
    active: bool,
    touched: bool,
    managed_live_socket_count: u64,
    managed_listener_count: u64,
    managed_instance_count: u64,
    managed_stdio_count: u64,
    managed_ws_count: u64,
    managed_turn_count: u64,
    managed_total_tokens: u64,
    app_server_summary: String,
}

#[derive(Clone, Debug, Default, Serialize)]
struct AppServerUsageDiscoveredRow {
    pid: u32,
    transport: String,
    coverage: String,
    listen_url: String,
    label: String,
}

#[derive(Clone, Debug, Default, Serialize)]
struct AppServerUsageSummary {
    account_count: usize,
    active_account_count: usize,
    total_live_sockets: u64,
    total_listeners: u64,
    total_managed_instances: u64,
    unmanaged_discovered_instances: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
struct AppServerUsageReport {
    generated_at: String,
    accounts: Vec<AppServerUsageAccountRow>,
    unassigned_discovered: Vec<AppServerUsageDiscoveredRow>,
    summary: AppServerUsageSummary,
}

fn run_app_server_usage_command(
    env: &Env,
    all: bool,
    json_output: bool,
    include_discovered: bool,
    managed_only: bool,
    active_only: bool,
    accounts: Vec<String>,
) -> Result<ExitCode> {
    let report = build_app_server_usage_report(
        env,
        all,
        include_discovered,
        managed_only,
        active_only,
        &accounts,
    )?;
    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(ExitCode::SUCCESS);
    }

    println!("account	label	live_ws	listen	managed	stdio	ws	turns	tokens");
    for row in &report.accounts {
        println!(
            "{}	{}	{}	{}	{}	{}	{}	{}	{}",
            row.account,
            row.label,
            row.managed_live_socket_count,
            row.managed_listener_count,
            row.managed_instance_count,
            row.managed_stdio_count,
            row.managed_ws_count,
            row.managed_turn_count,
            row.managed_total_tokens,
        );
    }

    if include_discovered && !managed_only && !report.unassigned_discovered.is_empty() {
        println!();
        println!("pid	transport	coverage	listen	label");
        for row in &report.unassigned_discovered {
            println!(
                "{}	{}	{}	{}	{}",
                row.pid, row.transport, row.coverage, row.listen_url, row.label
            );
        }
    }

    Ok(ExitCode::SUCCESS)
}

fn build_app_server_usage_report(
    env: &Env,
    all: bool,
    include_discovered: bool,
    managed_only: bool,
    active_only: bool,
    accounts: &[String],
) -> Result<AppServerUsageReport> {
    let targets = app_server_probe_targets(env, all, accounts)?;
    let active = active_account(env).unwrap_or_default();
    let touched = touched_account(env).unwrap_or_default();
    let resolved = resolved_account_metas(env)?;
    let account_meta = resolved
        .iter()
        .map(|row| (row.account.clone(), row.metadata.clone()))
        .collect::<std::collections::BTreeMap<_, _>>();
    let current_processes = current_app_server_processes()?;
    let running_pids = current_processes
        .iter()
        .map(|(pid, _)| *pid)
        .collect::<std::collections::BTreeSet<_>>();
    let instances = discover_app_server_instances_with_processes(env, &current_processes)?;

    let mut account_rows = targets
        .into_iter()
        .map(|account| {
            let meta = account_meta
                .get(&account)
                .cloned()
                .unwrap_or_else(|| read_metadata(&env.metadata_file(&account)));
            Ok((
                account.clone(),
                AppServerUsageAccountRow {
                    label: rendered_display_name(&account, &meta, &resolved),
                    email: meta.email.to_ascii_lowercase(),
                    active: account == active,
                    touched: account == touched,
                    account,
                    ..AppServerUsageAccountRow::default()
                },
            ))
        })
        .collect::<Result<std::collections::BTreeMap<_, _>>>()?;

    let mut unassigned_discovered = Vec::new();
    for instance in instances {
        if !app_server_instance_is_live(&instance, &running_pids) {
            continue;
        }
        if instance.managed {
            let Some(row) = account_rows.get_mut(&instance.source_account) else {
                continue;
            };
            if app_server_instance_is_connection(&instance) {
                row.managed_live_socket_count += 1;
            } else {
                row.managed_instance_count += 1;
                match instance.transport.as_str() {
                    "stdio" => row.managed_stdio_count += 1,
                    "ws" => row.managed_ws_count += 1,
                    _ => {}
                }
                if instance.coverage == "listener" {
                    row.managed_listener_count += 1;
                }
            }
            row.managed_turn_count = row.managed_turn_count.saturating_add(instance.turn_count);
            row.managed_total_tokens = row
                .managed_total_tokens
                .saturating_add(instance.total_tokens);
        } else if include_discovered && !managed_only {
            unassigned_discovered.push(AppServerUsageDiscoveredRow {
                pid: instance.pid.unwrap_or_default(),
                transport: instance.transport.clone(),
                coverage: instance.coverage.clone(),
                listen_url: instance
                    .listen_url
                    .clone()
                    .unwrap_or_else(|| "stdio://".to_string()),
                label: instance.label.clone(),
            });
        }
    }

    let mut accounts = account_rows
        .into_values()
        .map(|mut row| {
            row.app_server_summary = render_app_server_summary(
                row.managed_live_socket_count,
                row.managed_listener_count,
                row.managed_instance_count,
            );
            row
        })
        .collect::<Vec<_>>();

    if active_only {
        accounts.retain(|row| {
            row.managed_live_socket_count > 0
                || row.managed_listener_count > 0
                || row.managed_instance_count > 0
        });
    }

    accounts.sort_by(|left, right| {
        (
            std::cmp::Reverse(left.managed_live_socket_count),
            std::cmp::Reverse(left.managed_listener_count),
            std::cmp::Reverse(left.managed_instance_count),
            left.label.to_ascii_lowercase(),
            left.account.to_ascii_lowercase(),
        )
            .cmp(&(
                std::cmp::Reverse(right.managed_live_socket_count),
                std::cmp::Reverse(right.managed_listener_count),
                std::cmp::Reverse(right.managed_instance_count),
                right.label.to_ascii_lowercase(),
                right.account.to_ascii_lowercase(),
            ))
    });
    unassigned_discovered.sort_by(|left, right| left.pid.cmp(&right.pid));

    let summary = AppServerUsageSummary {
        account_count: accounts.len(),
        active_account_count: accounts
            .iter()
            .filter(|row| row.managed_live_socket_count > 0 || row.managed_listener_count > 0)
            .count(),
        total_live_sockets: accounts
            .iter()
            .map(|row| row.managed_live_socket_count)
            .sum(),
        total_listeners: accounts.iter().map(|row| row.managed_listener_count).sum(),
        total_managed_instances: accounts.iter().map(|row| row.managed_instance_count).sum(),
        unmanaged_discovered_instances: unassigned_discovered.len() as u64,
    };

    Ok(AppServerUsageReport {
        generated_at: now_rfc3339(),
        accounts,
        unassigned_discovered,
        summary,
    })
}

fn render_app_server_summary(live_sockets: u64, listeners: u64, managed_instances: u64) -> String {
    let mut parts = Vec::new();
    if live_sockets > 0 {
        parts.push(format!("ws:{live_sockets}"));
    }
    if listeners > 0 {
        parts.push(format!("listen:{listeners}"));
    }
    if managed_instances > 0 {
        parts.push(format!("app:{managed_instances}"));
    }
    parts.join(" ")
}

fn apply_app_server_usage_to_account_records(
    rows: &mut [AccountRecord],
    usage_by_account: &std::collections::BTreeMap<String, AppServerUsageAccountRow>,
    unmanaged_total: u64,
) {
    for row in rows {
        row.app_server_unmanaged_total = unmanaged_total;
        if let Some(usage) = usage_by_account.get(&row.account) {
            row.app_server_live_sockets = usage.managed_live_socket_count;
            row.app_server_listeners = usage.managed_listener_count;
            row.app_server_managed_instances = usage.managed_instance_count;
            row.app_server_stdio_instances = usage.managed_stdio_count;
            row.app_server_ws_instances = usage.managed_ws_count;
            row.app_server_summary = usage.app_server_summary.clone();
        }
    }
}

fn apply_process_usage_to_account_records(
    rows: &mut [AccountRecord],
    usage_by_account: &std::collections::BTreeMap<String, v2_process_usage::ProcessUsage>,
) {
    for row in rows {
        if let Some(usage) = usage_by_account.get(&row.account) {
            row.live_codex_processes = usage.live_processes;
            row.process_pressure_summary = render_process_pressure_summary(usage.live_processes);
        }
    }
}

fn apply_combined_pressure_to_account_records(rows: &mut [AccountRecord]) {
    for row in rows {
        row.combined_pressure_score = combined_pressure_score(row);
        row.combined_pressure_summary = render_combined_pressure_summary(row);
    }
}

fn apply_recent_activity_to_account_records(
    rows: &mut [AccountRecord],
    activity_by_account: &std::collections::BTreeMap<String, activity::ActivityUsage>,
) {
    for row in rows {
        if let Some(activity) = activity_by_account.get(&row.account) {
            row.recent_hot_activity = activity.hot_events;
            row.recent_warm_activity = activity.warm_events;
            row.recent_activity_summary =
                render_recent_activity_summary(activity.hot_events, activity.warm_events);
        }
    }
}

fn apply_session_usage_to_account_records(
    rows: &mut [AccountRecord],
    usage_by_account: &std::collections::BTreeMap<String, v2_sessions::SessionUsage>,
) {
    for row in rows {
        if let Some(usage) = usage_by_account.get(&row.account) {
            row.active_hot_sessions = usage.hot_sessions;
            row.active_warm_sessions = usage.warm_sessions;
            row.pinned_sessions = usage.pinned_sessions;
            row.session_pressure_summary = render_session_pressure_summary(
                usage.hot_sessions,
                usage.warm_sessions,
                usage.pinned_sessions,
            );
        }
    }
}

fn render_recent_activity_summary(hot_events: u64, warm_events: u64) -> String {
    let mut parts = Vec::new();
    if hot_events > 0 {
        parts.push(format!("hot:{hot_events}"));
    }
    if warm_events > 0 {
        parts.push(format!("warm:{warm_events}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("recent {}", parts.join(" "))
    }
}

fn render_process_pressure_summary(live_processes: u64) -> String {
    if live_processes == 0 {
        String::new()
    } else {
        format!("codex-live:{live_processes}")
    }
}

fn combined_pressure_score(row: &AccountRecord) -> u64 {
    row.live_codex_processes
        .saturating_mul(10_000)
        .saturating_add(row.app_server_live_sockets.saturating_mul(1_000))
        .saturating_add(row.active_hot_sessions.saturating_mul(800))
        .saturating_add(row.app_server_listeners.saturating_mul(200))
        .saturating_add(row.active_warm_sessions.saturating_mul(120))
        .saturating_add(row.pinned_sessions.saturating_mul(40))
        .saturating_add(row.app_server_managed_instances.saturating_mul(25))
        .saturating_add(row.recent_hot_activity.saturating_mul(20))
        .saturating_add(row.recent_warm_activity.saturating_mul(10))
}

fn render_combined_pressure_summary(row: &AccountRecord) -> String {
    let score = combined_pressure_score(row);
    if score == 0 {
        return String::new();
    }

    let mut parts = Vec::new();
    if row.live_codex_processes > 0 {
        parts.push(format!("cdx:{}", row.live_codex_processes));
    }
    if row.active_hot_sessions > 0 || row.active_warm_sessions > 0 || row.pinned_sessions > 0 {
        parts.push(format!(
            "sess:{}/{}/{}",
            row.active_hot_sessions, row.active_warm_sessions, row.pinned_sessions
        ));
    }
    if row.recent_hot_activity > 0 || row.recent_warm_activity > 0 {
        parts.push(format!(
            "recent:{}/{}",
            row.recent_hot_activity, row.recent_warm_activity
        ));
    }
    if row.app_server_live_sockets > 0
        || row.app_server_listeners > 0
        || row.app_server_managed_instances > 0
    {
        parts.push(format!(
            "app:{}/{}/{}",
            row.app_server_live_sockets, row.app_server_listeners, row.app_server_managed_instances
        ));
    }

    format!("pressure {} {}", score, parts.join(" "))
}

fn render_session_pressure_summary(
    hot_sessions: u64,
    warm_sessions: u64,
    pinned_sessions: u64,
) -> String {
    let mut parts = Vec::new();
    if hot_sessions > 0 {
        parts.push(format!("live:{hot_sessions}"));
    }
    if warm_sessions > 0 {
        parts.push(format!("warm:{warm_sessions}"));
    }
    if pinned_sessions > 0 {
        parts.push(format!("pins:{pinned_sessions}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("sessions {}", parts.join(" "))
    }
}

fn app_server_instance_is_connection(instance: &AppServerInstanceLedger) -> bool {
    instance.managed
        && instance.transport == "ws"
        && instance.coverage == "telemetry"
        && instance.instance_id.contains("-conn-")
}

fn app_server_instance_is_live(
    instance: &AppServerInstanceLedger,
    running_pids: &std::collections::BTreeSet<u32>,
) -> bool {
    if instance.exited_at.is_some() {
        return false;
    }
    match instance.pid {
        Some(pid) if !running_pids.is_empty() => running_pids.contains(&pid),
        _ => true,
    }
}

fn run_app_server_probe_command(
    env: &Env,
    all: bool,
    json_output: bool,
    force: bool,
    max_age_secs: u64,
    accounts: Vec<String>,
) -> Result<ExitCode> {
    let targets = app_server_probe_targets(env, all, &accounts)?;
    let mut probes = Vec::new();
    for target in targets {
        match load_or_refresh_app_server_probe(env, &target, force, max_age_secs) {
            Ok(probe) => probes.push(probe),
            Err(err) => probes.push(error_probe_record(env, &target, err.to_string())?),
        }
    }
    if json_output {
        println!("{}", serde_json::to_string_pretty(&probes)?);
    } else {
        for probe in &probes {
            let plan = probe
                .rate_limits
                .as_ref()
                .and_then(|limits| limits.plan_type.clone())
                .or_else(|| {
                    probe
                        .account
                        .as_ref()
                        .and_then(|account| account.plan_type.clone())
                })
                .unwrap_or_else(|| "unknown".to_string());
            let state = if probe.error.is_some() { "ERR" } else { "OK" };
            println!(
                "{}\t{}\t{}\t{}",
                probe.source_account, probe.label, plan, state
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn run_app_server_discover_command(env: &Env, json_output: bool) -> Result<ExitCode> {
    let instances = discover_app_server_instances(env)?;
    if json_output {
        println!("{}", serde_json::to_string_pretty(&instances)?);
    } else {
        for instance in instances {
            println!(
                "{}\t{}\t{}\t{}",
                instance.pid.unwrap_or_default(),
                instance.transport,
                instance.coverage,
                instance
                    .listen_url
                    .unwrap_or_else(|| "stdio://".to_string())
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn app_server_probe_targets(env: &Env, all: bool, accounts: &[String]) -> Result<Vec<String>> {
    if all {
        return visible_account_names(env);
    }
    if !accounts.is_empty() {
        return accounts
            .iter()
            .map(|account| resolve_account(env, account))
            .collect();
    }
    if let Some(active) = active_account(env) {
        return Ok(vec![active]);
    }
    visible_account_names(env)
}

fn load_or_refresh_app_server_probe(
    env: &Env,
    account: &str,
    force: bool,
    max_age_secs: u64,
) -> Result<AppServerProbeRecord> {
    let path = probe_path(&env.base_home, account);
    if !force
        && let Some(cached) = load_probe(&path)?
        && probe_is_fresh(&cached, max_age_secs)
    {
        return Ok(cached);
    }
    refresh_app_server_probe(env, account)
}

fn refresh_app_server_probe(env: &Env, account: &str) -> Result<AppServerProbeRecord> {
    let resolved = resolve_account(env, account)?;
    let probe = match run_live_app_server_probe(env, &resolved) {
        Ok(probe) => probe,
        Err(err) => error_probe_record(env, &resolved, err.to_string())?,
    };
    write_probe(&probe_path(&env.base_home, &resolved), &probe)?;
    Ok(probe)
}

fn probe_is_fresh(probe: &AppServerProbeRecord, max_age_secs: u64) -> bool {
    let Some(fetched_at) = parse_rfc3339_utc(&probe.fetched_at) else {
        return false;
    };
    let effective_max_age_secs = if probe.error.is_some() {
        max_age_secs.min(10)
    } else {
        max_age_secs
    };
    let age = Utc::now()
        .signed_duration_since(fetched_at)
        .num_seconds()
        .max(0) as u64;
    age <= effective_max_age_secs
}

fn run_live_app_server_probe(env: &Env, account: &str) -> Result<AppServerProbeRecord> {
    let meta = read_metadata(&env.metadata_file(account));
    let mut rpc = AppServerRpcSession::spawn(codex_env_command(env, account)?)?;
    rpc.initialize("cdx-wrapper", "0.1.0")?;

    let account_value = rpc.request("account/read", json!({ "refreshToken": false }))?;
    let rate_limits_value = rpc.request("account/rateLimits/read", json!({}))?;
    let thread_list_value = rpc.request(
        "thread/list",
        json!({
            "limit": 50,
            "archived": false,
            "sourceKinds": ["appServer"]
        }),
    )?;

    let mut probe = base_probe_record(account, &meta);
    probe.account = parse_account_snapshot(account_value.get("account"));
    probe.rate_limits = parse_rate_limits_snapshot(rate_limits_value.get("rateLimits"));
    probe.rate_limits_by_limit_id =
        parse_rate_limits_map(rate_limits_value.get("rateLimitsByLimitId"));
    probe.threads = parse_thread_list(thread_list_value.get("data"));
    if probe.rate_limits.is_none()
        && let Some(first) = probe.rate_limits_by_limit_id.values().next().cloned()
    {
        probe.rate_limits = Some(first);
    }
    update_metadata_from_probe(env, account, &meta, &probe)?;
    Ok(probe)
}

fn update_metadata_from_probe(
    env: &Env,
    account: &str,
    existing: &Metadata,
    probe: &AppServerProbeRecord,
) -> Result<()> {
    let mut next = existing.clone();
    let mut cleared_stale_free_block = false;
    if let Some(account_snapshot) = &probe.account {
        if let Some(email) = &account_snapshot.email {
            next.email = email.clone();
        }
        if let Some(plan_type) = &account_snapshot.plan_type {
            next.last_known_plan_type = plan_type.clone();
            next.last_known_plan_tier = normalize_lane_key(plan_type);
            next.lane_key = normalize_lane_key(plan_type);
            next.lane_source = "app_server".to_string();
            next.lane_last_confirmed_at = probe.fetched_at.clone();
            next.last_plan_seen_at = probe.fetched_at.clone();
            let workspace = WorkspaceHint {
                key: next.workspace_key.clone(),
                title: next.workspace_title.clone(),
            };
            upsert_metadata_entitlement(
                &mut next,
                plan_type,
                &workspace,
                "app_server",
                &probe.fetched_at,
                plan_type,
            );
            if lane_is_paid(plan_type) {
                next.free_plan_since.clear();
                if next.route_blocked_reason.trim() == "free_plan" {
                    next.route_blocked_reason.clear();
                }
                cleared_stale_free_block = true;
            }
        }
    } else if let Some(rate_limits) = &probe.rate_limits
        && let Some(plan_type) = &rate_limits.plan_type
    {
        next.last_known_plan_type = plan_type.clone();
        next.last_known_plan_tier = normalize_lane_key(plan_type);
        next.lane_key = normalize_lane_key(plan_type);
        next.lane_source = "app_server".to_string();
        next.lane_last_confirmed_at = probe.fetched_at.clone();
        next.last_plan_seen_at = probe.fetched_at.clone();
        let workspace = WorkspaceHint {
            key: next.workspace_key.clone(),
            title: next.workspace_title.clone(),
        };
        upsert_metadata_entitlement(
            &mut next,
            plan_type,
            &workspace,
            "app_server",
            &probe.fetched_at,
            plan_type,
        );
        if lane_is_paid(plan_type) {
            next.free_plan_since.clear();
            if next.route_blocked_reason.trim() == "free_plan" {
                next.route_blocked_reason.clear();
            }
            cleared_stale_free_block = true;
        }
    }
    if !cleared_stale_free_block
        && next.route_blocked_reason.trim() == "free_plan"
        && lane_is_paid(&next.last_known_plan_type)
    {
        next.free_plan_since.clear();
        next.route_blocked_reason.clear();
    }
    if next.identity_key.is_empty() {
        next.identity_key = metadata_identity_key(&next);
    }
    inherit_canonical_lane_metadata(env, account, &mut next);
    next.entitlements = normalized_metadata_entitlements(&next);
    write_metadata(&env.metadata_file(account), &next)
}

fn error_probe_record(env: &Env, account: &str, error: String) -> Result<AppServerProbeRecord> {
    let resolved = resolve_account(env, account)?;
    let meta = read_metadata(&env.metadata_file(&resolved));
    let mut probe = base_probe_record(&resolved, &meta);
    probe.error = Some(error);
    Ok(probe)
}

fn base_probe_record(account: &str, meta: &Metadata) -> AppServerProbeRecord {
    AppServerProbeRecord {
        version: 1,
        source: "app_server_probe".to_string(),
        fetched_at: now_rfc3339(),
        source_account: account.to_string(),
        identity_key: metadata_identity_key(meta),
        lane_key: metadata_lane_key(meta),
        record_key: metadata_record_key(meta),
        email: meta.email.to_ascii_lowercase(),
        label: if meta.label.is_empty() {
            account.to_string()
        } else {
            meta.label.clone()
        },
        account_id: meta.account_id.clone(),
        account: None,
        rate_limits: None,
        rate_limits_by_limit_id: std::collections::BTreeMap::new(),
        threads: Vec::new(),
        error: None,
    }
}

fn initial_instance_ledger(
    env: &Env,
    account: &str,
    instance_id: &str,
    transport: &str,
    listen_url: Option<String>,
    probe: Option<&AppServerProbeRecord>,
) -> Result<AppServerInstanceLedger> {
    let meta = read_metadata(&env.metadata_file(account));
    Ok(AppServerInstanceLedger {
        version: 1,
        source: "app_server".to_string(),
        instance_id: instance_id.to_string(),
        managed: true,
        pid: None,
        transport: transport.to_string(),
        coverage: if transport == "stdio" {
            "telemetry".to_string()
        } else {
            "launch-only".to_string()
        },
        listen_url,
        source_account: account.to_string(),
        identity_key: metadata_identity_key(&meta),
        lane_key: metadata_lane_key(&meta),
        record_key: metadata_record_key(&meta),
        email: meta.email.to_ascii_lowercase(),
        label: if meta.label.is_empty() {
            account.to_string()
        } else {
            meta.label
        },
        started_at: now_rfc3339(),
        updated_at: now_rfc3339(),
        exited_at: None,
        account: probe.and_then(|probe| probe.account.clone()),
        rate_limits: probe.and_then(|probe| probe.rate_limits.clone()),
        rate_limits_by_limit_id: probe
            .map(|probe| probe.rate_limits_by_limit_id.clone())
            .unwrap_or_default(),
        thread_count: probe
            .map(|probe| probe.threads.len() as u64)
            .unwrap_or_default(),
        turn_count: 0,
        total_tokens: 0,
        threads: probe.map(|probe| probe.threads.clone()).unwrap_or_default(),
    })
}

fn persist_instance_ledger(env: &Env, ledger: &Arc<Mutex<AppServerInstanceLedger>>) -> Result<()> {
    let snapshot = ledger
        .lock()
        .expect("app-server ledger lock poisoned")
        .clone();
    write_instance(
        &instance_path(&env.base_home, &snapshot.instance_id),
        &snapshot,
    )
}

fn app_server_transport(args: &[OsString]) -> String {
    let listen = app_server_listen_url(args).unwrap_or_else(|| "stdio://".to_string());
    if listen.starts_with("ws://") {
        "ws".to_string()
    } else {
        "stdio".to_string()
    }
}

fn app_server_listen_url(args: &[OsString]) -> Option<String> {
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy();
        if let Some(value) = text.strip_prefix("--listen=") {
            return Some(value.to_string());
        }
        if text == "--listen" {
            return iter.next().map(|value| value.to_string_lossy().to_string());
        }
    }
    None
}

fn current_app_server_processes() -> Result<Vec<(u32, String)>> {
    let processes = Command::new("ps")
        .args(["-eo", "pid=,args="])
        .output()
        .context("failed to run ps for app-server discovery")?;
    let stdout = String::from_utf8_lossy(&processes.stdout);
    let mut rows = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.contains("app-server") || !trimmed.contains("codex") {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(pid_text) = parts.next() else {
            continue;
        };
        let Some(cmdline) = parts.next() else {
            continue;
        };
        let Ok(pid) = pid_text.trim().parse::<u32>() else {
            continue;
        };
        rows.push((pid, cmdline.to_string()));
    }
    Ok(rows)
}

fn discover_app_server_instances(env: &Env) -> Result<Vec<AppServerInstanceLedger>> {
    let processes = current_app_server_processes()?;
    discover_app_server_instances_with_processes(env, &processes)
}

fn discover_app_server_instances_with_processes(
    env: &Env,
    processes: &[(u32, String)],
) -> Result<Vec<AppServerInstanceLedger>> {
    let mut ledgers = load_instances(&env.base_home)?;
    let mut known_pids = std::collections::BTreeSet::new();
    for ledger in &ledgers {
        if let Some(pid) = ledger.pid {
            known_pids.insert(pid);
        }
    }

    for (pid, cmdline) in processes {
        if known_pids.contains(pid) {
            continue;
        }
        ledgers.push(AppServerInstanceLedger {
            version: 1,
            source: "app_server".to_string(),
            instance_id: format!("raw-{pid}"),
            managed: false,
            pid: Some(*pid),
            transport: if cmdline.contains("ws://") {
                "ws".to_string()
            } else {
                "stdio".to_string()
            },
            coverage: "discovered-only".to_string(),
            listen_url: parse_listen_from_cmdline(cmdline),
            source_account: String::new(),
            identity_key: String::new(),
            lane_key: "unknown".to_string(),
            record_key: String::new(),
            email: String::new(),
            label: "raw app-server".to_string(),
            started_at: String::new(),
            updated_at: now_rfc3339(),
            exited_at: None,
            account: None,
            rate_limits: None,
            rate_limits_by_limit_id: std::collections::BTreeMap::new(),
            thread_count: 0,
            turn_count: 0,
            total_tokens: 0,
            threads: Vec::new(),
        });
    }
    Ok(ledgers)
}

fn parse_listen_from_cmdline(cmdline: &str) -> Option<String> {
    let parts = cmdline.split_whitespace().collect::<Vec<_>>();
    for (index, part) in parts.iter().enumerate() {
        if let Some(value) = part.strip_prefix("--listen=") {
            return Some(value.to_string());
        }
        if *part == "--listen" {
            return parts.get(index + 1).map(|value| (*value).to_string());
        }
    }
    None
}

fn parse_account_snapshot(value: Option<&Value>) -> Option<AppServerAccountSnapshot> {
    let value = value?;
    let object = value.as_object()?;
    Some(AppServerAccountSnapshot {
        auth_mode: object
            .get("type")
            .and_then(Value::as_str)
            .map(|value| value.to_string()),
        email: object
            .get("email")
            .and_then(Value::as_str)
            .map(|value| value.to_ascii_lowercase()),
        plan_type: object
            .get("planType")
            .and_then(Value::as_str)
            .map(|value| value.to_string()),
    })
}

fn parse_rate_limits_snapshot(value: Option<&Value>) -> Option<AppServerRateLimitSnapshot> {
    let value = value?;
    let object = value.as_object()?;
    Some(AppServerRateLimitSnapshot {
        limit_id: object
            .get("limitId")
            .and_then(Value::as_str)
            .map(|value| value.to_string()),
        limit_name: object
            .get("limitName")
            .and_then(Value::as_str)
            .map(|value| value.to_string()),
        plan_type: object
            .get("planType")
            .and_then(Value::as_str)
            .map(|value| value.to_string()),
        primary: parse_rate_window(object.get("primary")),
        secondary: parse_rate_window(object.get("secondary")),
    })
}

fn parse_rate_limits_map(
    value: Option<&Value>,
) -> std::collections::BTreeMap<String, AppServerRateLimitSnapshot> {
    let mut snapshots = std::collections::BTreeMap::new();
    let Some(object) = value.and_then(Value::as_object) else {
        return snapshots;
    };
    for (key, value) in object {
        if let Some(snapshot) = parse_rate_limits_snapshot(Some(value)) {
            snapshots.insert(key.clone(), snapshot);
        }
    }
    snapshots
}

fn parse_rate_window(value: Option<&Value>) -> Option<AppServerRateWindow> {
    let value = value?;
    let object = value.as_object()?;
    let used_percent = object.get("usedPercent").and_then(value_as_i64);
    Some(AppServerRateWindow {
        used_percent,
        remaining_percent: used_percent.map(|value| 100 - value),
        window_duration_mins: object.get("windowDurationMins").and_then(value_as_i64),
        resets_at: object
            .get("resetsAt")
            .and_then(value_as_i64)
            .and_then(epoch_seconds_to_rfc3339),
    })
}

fn parse_thread_list(value: Option<&Value>) -> Vec<AppServerThreadSummary> {
    let mut threads = Vec::new();
    let Some(items) = value.and_then(Value::as_array) else {
        return threads;
    };
    for item in items {
        if let Some(thread) = parse_thread_summary(item) {
            threads.push(thread);
        }
    }
    threads
}

fn parse_thread_summary(value: &Value) -> Option<AppServerThreadSummary> {
    let object = value.as_object()?;
    Some(AppServerThreadSummary {
        thread_id: object.get("id")?.as_str()?.to_string(),
        preview: object
            .get("preview")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        cwd: object
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        model_provider: object
            .get("modelProvider")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        source: object
            .get("source")
            .map(value_to_compact_string)
            .unwrap_or_else(|| "unknown".to_string()),
        status: object
            .get("status")
            .map(value_to_compact_string)
            .unwrap_or_else(|| "unknown".to_string()),
        created_at: object.get("createdAt").and_then(value_as_i64),
        updated_at: object.get("updatedAt").and_then(value_as_i64),
        latest_turn_id: None,
        total_tokens: 0,
    })
}

fn update_ledger_from_server_message(
    ledger: &Arc<Mutex<AppServerInstanceLedger>>,
    message: &Value,
) {
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return;
    };
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let mut guard = ledger.lock().expect("app-server ledger lock poisoned");
    match method {
        "account/updated" => {
            let auth_mode = params
                .get("authMode")
                .and_then(Value::as_str)
                .map(|value| value.to_string());
            let plan_type = params
                .get("planType")
                .and_then(Value::as_str)
                .map(|value| value.to_string());
            let mut account = guard.account.clone().unwrap_or_default();
            account.auth_mode = auth_mode;
            if plan_type.is_some() {
                account.plan_type = plan_type.clone();
            }
            guard.account = Some(account);
        }
        "account/rateLimits/updated" => {
            guard.rate_limits = parse_rate_limits_snapshot(params.get("rateLimits"));
        }
        "thread/started" => {
            if let Some(thread) = params.get("thread").and_then(parse_thread_summary)
                && !guard
                    .threads
                    .iter()
                    .any(|item| item.thread_id == thread.thread_id)
            {
                guard.threads.push(thread);
                guard.thread_count = guard.threads.len() as u64;
            }
        }
        "turn/started" | "turn/completed" => {
            guard.turn_count += 1;
            let thread_id = params
                .get("threadId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let turn_id = params
                .get("turn")
                .and_then(|turn| turn.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if let Some(thread) = guard
                .threads
                .iter_mut()
                .find(|thread| thread.thread_id == thread_id)
            {
                thread.latest_turn_id = Some(turn_id);
            }
        }
        "thread/tokenUsage/updated" => {
            let thread_id = params
                .get("threadId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let total_tokens = params
                .get("tokenUsage")
                .and_then(|usage| usage.get("total"))
                .and_then(value_as_u64)
                .unwrap_or_default();
            if let Some(index) = guard
                .threads
                .iter()
                .position(|thread| thread.thread_id == thread_id)
            {
                let previous_total = guard.threads[index].total_tokens;
                guard.total_tokens = guard
                    .total_tokens
                    .saturating_sub(previous_total)
                    .saturating_add(total_tokens);
                guard.threads[index].total_tokens = total_tokens;
            }
        }
        _ => {}
    }
    guard.updated_at = now_rfc3339();
}

fn value_as_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_f64().map(|value| value as i64))
}

fn value_as_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_i64().map(|value| value.max(0) as u64))
}

fn value_to_compact_string(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_string();
    }
    serde_json::to_string(value).unwrap_or_else(|_| "unknown".to_string())
}

fn epoch_seconds_to_rfc3339(value: i64) -> Option<String> {
    chrono::DateTime::<Utc>::from_timestamp(value, 0).map(|time| time.to_rfc3339())
}

fn parse_rfc3339_utc(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

struct AppServerRpcSession {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl AppServerRpcSession {
    fn spawn(mut command: Command) -> Result<Self> {
        let mut child = command
            .args(["-s", "read-only", "-a", "untrusted", "app-server"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to start codex app-server probe")?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("missing probe stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("missing probe stdout"))?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
        })
    }

    fn initialize(&mut self, client_name: &str, client_version: &str) -> Result<()> {
        let _ = self.request(
            "initialize",
            json!({
                "clientInfo": {
                    "name": client_name,
                    "version": client_version,
                },
                "capabilities": Value::Null,
            }),
        )?;
        self.notify("initialized", json!({}))
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send_payload(json!({
            "id": id,
            "method": method,
            "params": params,
        }))?;
        loop {
            let message = self.read_message()?;
            if message.get("method").is_some() && message.get("id").is_none() {
                continue;
            }
            if message.get("id").and_then(value_as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                bail!(
                    "app-server {method} failed: {}",
                    value_to_compact_string(error)
                );
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send_payload(json!({
            "method": method,
            "params": params,
        }))
    }

    fn send_payload(&mut self, payload: Value) -> Result<()> {
        self.stdin
            .write_all(serde_json::to_string(&payload)?.as_bytes())?;
        self.stdin.write_all(b"\n")?;
        self.stdin.flush()?;
        Ok(())
    }

    fn read_message(&mut self) -> Result<Value> {
        let mut line = String::new();
        loop {
            line.clear();
            let read = self.stdout.read_line(&mut line)?;
            if read == 0 {
                bail!("codex app-server probe closed stdout");
            }
            if line.trim().is_empty() {
                continue;
            }
            return serde_json::from_str(line.trim_end())
                .context("failed to parse app-server JSON-RPC message");
        }
    }
}

impl Drop for AppServerRpcSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn resolve_resume_target_id(env: &Env, target: &str) -> Result<String> {
    let output = Command::new(codex_session_binary(env)?)
        .arg("resolve-target")
        .arg(target)
        .output()?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        Ok(String::new())
    }
}

fn is_full_session_id(target: &str) -> bool {
    Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
        .expect("valid full session id regex")
        .is_match(target)
}

fn resolve_pinned_resume(env: &Env, target: &str) -> Result<Option<(String, String)>> {
    let output = Command::new(codex_session_binary(env)?)
        .arg("resolve-pinned")
        .arg(target)
        .output()?;
    if !output.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let mut parts = text.splitn(2, '\t');
    let session_id = parts.next().unwrap_or_default().to_string();
    let account = parts.next().unwrap_or_default().to_string();
    if session_id.is_empty() || account.is_empty() {
        Ok(None)
    } else {
        Ok(Some((session_id, account)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CachedQuotaSummary {
    state: String,
    five_remaining: i64,
    seven_remaining: i64,
    five_reset_at: Option<String>,
    seven_reset_at: Option<String>,
    evidence_level: String,
    verified_at: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CachedQuotaMatchKind {
    RecordKey,
    IdentityLane,
    SourceAccount,
    EmailLane,
    EmailOnly,
}

fn evidence_rank(level: &str) -> i32 {
    match level {
        "app_server_live" => 0,
        "live_verified" => 1,
        "fallback_verified" => 2,
        "weak_cached" => 3,
        "saved_only" => 4,
        "probe_error" => 5,
        _ => 6,
    }
}

fn evidence_tag(level: &str) -> Option<&'static str> {
    match level {
        "fallback_verified" => Some("fb"),
        "weak_cached" => Some("weak"),
        _ => None,
    }
}

fn match_kind_is_verified(kind: CachedQuotaMatchKind) -> bool {
    matches!(
        kind,
        CachedQuotaMatchKind::RecordKey
            | CachedQuotaMatchKind::IdentityLane
            | CachedQuotaMatchKind::EmailLane
    )
}

fn parse_remaining_percent(window: Option<&Value>) -> i64 {
    window
        .and_then(|window| window.get("remaining_percent"))
        .and_then(|value| match value {
            Value::Number(number) => number.as_i64(),
            Value::String(text) => text.parse::<i64>().ok(),
            _ => None,
        })
        .unwrap_or(-1)
}

fn parse_reset_at(window: Option<&Value>) -> Option<String> {
    window
        .and_then(|window| window.get("reset_at"))
        .and_then(Value::as_str)
        .map(|value| value.to_string())
        .or_else(|| {
            window
                .and_then(|window| window.get("resets_at"))
                .and_then(Value::as_str)
                .map(|value| value.to_string())
        })
}

fn rate_window_has_expired_reset(window: Option<&AppServerRateWindow>) -> bool {
    let Some(window) = window else {
        return false;
    };
    let remaining = window.remaining_percent.unwrap_or(-1);
    if remaining != 0 {
        return false;
    }
    let Some(reset_at) = window.resets_at.as_deref() else {
        return false;
    };
    let Some(reset_at) = parse_rfc3339_utc(reset_at) else {
        return false;
    };
    reset_at <= Utc::now()
}

fn probe_should_refresh_after_reset(probe: &AppServerProbeRecord) -> bool {
    let Some(summary) = app_server_quota_summary_from_probe(probe) else {
        return false;
    };
    if summary.state != "STOP" {
        return false;
    }
    let Some(rate_limits) = best_app_server_rate_limits(probe) else {
        return false;
    };
    rate_window_has_expired_reset(rate_limits.primary.as_ref())
        || rate_window_has_expired_reset(rate_limits.secondary.as_ref())
}

#[cfg(test)]
fn account_list_probe_refresh_override() -> &'static std::sync::Mutex<Option<AppServerProbeRecord>>
{
    use std::sync::{Mutex, OnceLock};

    static OVERRIDE: OnceLock<Mutex<Option<AppServerProbeRecord>>> = OnceLock::new();
    OVERRIDE.get_or_init(|| Mutex::new(None))
}

#[cfg(test)]
fn test_set_account_list_probe_refresh_override(probe: AppServerProbeRecord) {
    *account_list_probe_refresh_override()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(probe);
}

#[cfg(test)]
fn test_take_account_list_probe_refresh_override() -> Option<AppServerProbeRecord> {
    account_list_probe_refresh_override()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
}

#[cfg(test)]
fn refresh_app_server_probe_for_account_list(
    env: &Env,
    account: &str,
) -> Result<AppServerProbeRecord> {
    if let Some(probe) = test_take_account_list_probe_refresh_override() {
        write_probe(&probe_path(&env.base_home, account), &probe)?;
        return Ok(probe);
    }
    refresh_app_server_probe(env, account)
}

#[cfg(not(test))]
fn refresh_app_server_probe_for_account_list(
    env: &Env,
    account: &str,
) -> Result<AppServerProbeRecord> {
    refresh_app_server_probe(env, account)
}

fn cached_or_missing_app_server_probe(env: &Env, account: &str) -> Option<AppServerProbeRecord> {
    let path = probe_path(&env.base_home, account);
    let cached = load_probe(&path).ok().flatten()?;
    if probe_should_refresh_after_reset(&cached) {
        return refresh_app_server_probe_for_account_list(env, account)
            .ok()
            .or(Some(cached));
    }
    Some(cached)
}

fn app_server_probe_plan_type(probe: &AppServerProbeRecord) -> Option<String> {
    probe
        .account
        .as_ref()
        .and_then(|account| account.plan_type.clone())
        .or_else(|| best_app_server_rate_limits(probe).and_then(|limits| limits.plan_type.clone()))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn app_server_quota_summary_from_probe(probe: &AppServerProbeRecord) -> Option<CachedQuotaSummary> {
    if probe.error.is_some() {
        return None;
    }

    let rate_limits = best_app_server_rate_limits(probe);
    let plan_type = rate_limits
        .and_then(|limits| limits.plan_type.as_deref())
        .or_else(|| {
            probe
                .account
                .as_ref()
                .and_then(|account| account.plan_type.as_deref())
        })
        .unwrap_or_default()
        .to_ascii_lowercase();

    let five_remaining = rate_limits
        .and_then(|limits| limits.primary.as_ref())
        .and_then(|window| window.remaining_percent)
        .unwrap_or(-1);
    let seven_remaining = rate_limits
        .and_then(|limits| limits.secondary.as_ref())
        .and_then(|window| window.remaining_percent)
        .unwrap_or(-1);

    let has_live_quota = five_remaining >= 0 || seven_remaining >= 0;
    if !has_live_quota && plan_type != "free" {
        return None;
    }

    let state = if plan_type == "free" {
        "FREE"
    } else if five_remaining == 0 || seven_remaining == 0 {
        "STOP"
    } else if (0..=10).contains(&five_remaining) || (0..=10).contains(&seven_remaining) {
        "WARN"
    } else {
        "OK"
    };

    Some(CachedQuotaSummary {
        state: state.to_string(),
        five_remaining,
        seven_remaining,
        five_reset_at: rate_limits
            .and_then(|limits| limits.primary.as_ref())
            .and_then(|window| window.resets_at.clone()),
        seven_reset_at: rate_limits
            .and_then(|limits| limits.secondary.as_ref())
            .and_then(|window| window.resets_at.clone()),
        evidence_level: "app_server_live".to_string(),
        verified_at: Some(probe.fetched_at.clone()),
    })
}

fn best_app_server_rate_limits(
    probe: &AppServerProbeRecord,
) -> Option<&AppServerRateLimitSnapshot> {
    let direct = probe.rate_limits.as_ref();
    let map_best = probe
        .rate_limits_by_limit_id
        .values()
        .max_by(|left, right| {
            app_server_rate_limits_rank(left).cmp(&app_server_rate_limits_rank(right))
        });
    match (direct, map_best) {
        (Some(direct), Some(best)) => {
            if app_server_rate_limits_rank(best) > app_server_rate_limits_rank(direct) {
                Some(best)
            } else {
                Some(direct)
            }
        }
        (Some(direct), None) => Some(direct),
        (None, Some(best)) => Some(best),
        (None, None) => None,
    }
}

fn app_server_rate_limits_rank(rate_limits: &AppServerRateLimitSnapshot) -> (i32, i32, i32, i32) {
    let plan = rate_limits.plan_type.as_deref().unwrap_or_default();
    let plan_rank = match plan {
        "business" => 4,
        "team" => 3,
        "plus" => 2,
        "free" => 1,
        _ => 0,
    };
    let has_secondary = rate_limits
        .secondary
        .as_ref()
        .and_then(|window| window.remaining_percent)
        .is_some() as i32;
    let secondary_remaining = rate_limits
        .secondary
        .as_ref()
        .and_then(|window| window.remaining_percent)
        .unwrap_or(-1) as i32;
    let primary_remaining = rate_limits
        .primary
        .as_ref()
        .and_then(|window| window.remaining_percent)
        .unwrap_or(-1) as i32;
    (
        plan_rank,
        has_secondary,
        secondary_remaining,
        primary_remaining,
    )
}

fn find_cached_quota_row<'a>(
    rows: &'a [Value],
    resolved: &str,
    meta: &Metadata,
) -> Option<(&'a Value, CachedQuotaMatchKind)> {
    let email = meta.email.to_ascii_lowercase();
    let record_key = metadata_record_key(meta);
    let identity_key = metadata_identity_key(meta);
    let lane_key = metadata_lane_key(meta);

    if !record_key.is_empty()
        && let Some(row) = rows.iter().find(|row| {
            row.get("record_key")
                .and_then(Value::as_str)
                .is_some_and(|value| value == record_key)
        })
    {
        return Some((row, CachedQuotaMatchKind::RecordKey));
    }

    if !identity_key.is_empty()
        && let Some(row) = rows.iter().find(|row| {
            row.get("identity_key")
                .and_then(Value::as_str)
                .is_some_and(|value| value == identity_key)
                && row
                    .get("lane_key")
                    .and_then(Value::as_str)
                    .is_some_and(|value| normalize_lane_key(value) == lane_key)
        })
    {
        return Some((row, CachedQuotaMatchKind::IdentityLane));
    }

    if let Some(row) = rows.iter().find(|row| {
        row.get("source_account")
            .and_then(Value::as_str)
            .is_some_and(|value| value == resolved)
    }) {
        return Some((row, CachedQuotaMatchKind::SourceAccount));
    }

    if !email.is_empty()
        && lane_key != "unknown"
        && let Some(row) = rows.iter().find(|row| {
            row.get("email")
                .and_then(Value::as_str)
                .map(|value| value.eq_ignore_ascii_case(&email))
                .unwrap_or(false)
                && row
                    .get("lane_key")
                    .and_then(Value::as_str)
                    .is_some_and(|value| normalize_lane_key(value) == lane_key)
        })
    {
        return Some((row, CachedQuotaMatchKind::EmailLane));
    }

    let pinned_lane_root = meta.lane_source.starts_with("cliproxy_");
    if pinned_lane_root {
        return None;
    }

    rows.iter()
        .find(|row| {
            row.get("email")
                .and_then(Value::as_str)
                .map(|value| value.eq_ignore_ascii_case(&email))
                .unwrap_or(false)
        })
        .map(|row| (row, CachedQuotaMatchKind::EmailOnly))
}

fn cached_quota_summary_from_row(
    env: &Env,
    resolved: &str,
    meta: &Metadata,
    row: &Value,
    match_kind: CachedQuotaMatchKind,
) -> CachedQuotaSummary {
    let quota = row.get("quota").cloned().unwrap_or(Value::Null);
    let alerts = row
        .get("alerts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let plan_type = quota
        .get("plan_type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let lane_key = normalize_lane_key(&plan_type);
    let quota_verified_at = quota
        .get("fetched_at")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty());
    let preserve_paid_authority =
        lane_key == "free" && metadata_has_newer_paid_authority(meta, quota_verified_at);

    let now = chrono::Utc::now().to_rfc3339();
    let meta_path = env.metadata_file(resolved);
    let _ = update_metadata_map(&meta_path, |object| {
        let has_authoritative_plan =
            !plan_type.trim().is_empty() && lane_key != "unknown" && !preserve_paid_authority;
        if has_authoritative_plan {
            object.insert(
                "last_known_plan_type".to_string(),
                Value::String(plan_type.clone()),
            );
            object.insert(
                "last_known_plan_tier".to_string(),
                Value::String(lane_key.clone()),
            );
            object.insert("lane_key".to_string(), Value::String(lane_key.clone()));
            object.insert(
                "lane_source".to_string(),
                Value::String("quota_cache".to_string()),
            );
            object.insert("last_plan_seen_at".to_string(), Value::String(now.clone()));
        }
        let mut entitlements = object
            .get("entitlements")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut updated = false;
        if has_authoritative_plan {
            for entitlement in &mut entitlements {
                let Some(item) = entitlement.as_object_mut() else {
                    continue;
                };
                let existing_key = item
                    .get("entitlement_key")
                    .and_then(Value::as_str)
                    .map(normalize_lane_key)
                    .unwrap_or_default();
                if existing_key == lane_key {
                    item.insert("lane_key".to_string(), Value::String(lane_key.clone()));
                    item.insert(
                        "lane_source".to_string(),
                        Value::String("quota_cache".to_string()),
                    );
                    item.insert(
                        "lane_last_confirmed_at".to_string(),
                        Value::String(now.clone()),
                    );
                    item.insert(
                        "last_known_plan_type".to_string(),
                        Value::String(plan_type.clone()),
                    );
                    updated = true;
                }
            }
        }
        if !updated && !lane_key.is_empty() && lane_key != "unknown" {
            entitlements.push(json!({
                "entitlement_key": lane_key,
                "lane_key": lane_key,
                "lane_source": "quota_cache",
                "lane_last_confirmed_at": now,
                "last_known_plan_type": plan_type,
            }));
        }
        object.insert("entitlements".to_string(), Value::Array(entitlements));
        if preserve_paid_authority {
            if object
                .get("route_blocked_reason")
                .and_then(Value::as_str)
                .is_some_and(|value| value == "free_plan")
            {
                object.remove("free_plan_since");
                object.remove("route_blocked_reason");
            }
        } else if plan_type == "free" {
            if object
                .get("free_plan_since")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .is_empty()
            {
                object.insert("free_plan_since".to_string(), Value::String(now.clone()));
            }
            object.insert(
                "route_blocked_reason".to_string(),
                Value::String("free_plan".to_string()),
            );
        } else {
            object.remove("free_plan_since");
            object.remove("route_blocked_reason");
        }
    });

    let has_live_quota = quota
        .get("fetched_at")
        .is_some_and(|value| !value.is_null())
        || quota
            .get("primary_window")
            .is_some_and(|value| value.is_object())
        || quota
            .get("secondary_window")
            .is_some_and(|value| value.is_object())
        || quota.get("allowed").is_some_and(|value| !value.is_null())
        || quota
            .get("limit_reached")
            .is_some_and(|value| !value.is_null());

    let evidence_level = if quota.get("error").is_some_and(|value| !value.is_null()) {
        "probe_error"
    } else if !has_live_quota {
        "saved_only"
    } else if quota
        .get("source")
        .and_then(Value::as_str)
        .is_some_and(|value| value == "legacy_wham")
        && match_kind_is_verified(match_kind)
    {
        "fallback_verified"
    } else if match_kind_is_verified(match_kind) {
        "live_verified"
    } else {
        "weak_cached"
    };

    let state = if plan_type == "free" {
        "FREE"
    } else if quota.get("error").is_some_and(|value| !value.is_null()) {
        "ERR"
    } else if !has_live_quota {
        "SAVED"
    } else if alerts
        .iter()
        .any(|item| item.as_str() == Some("weekly-exhausted"))
        || quota
            .get("allowed")
            .and_then(Value::as_bool)
            .is_some_and(|value| !value)
        || quota
            .get("limit_reached")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        "STOP"
    } else if !alerts.is_empty() {
        "WARN"
    } else {
        "OK"
    };

    let primary = quota.get("primary_window");
    let secondary = quota.get("secondary_window");
    let _ = meta; // keeps signature aligned with account metadata based callers
    CachedQuotaSummary {
        state: state.to_string(),
        five_remaining: parse_remaining_percent(primary),
        seven_remaining: parse_remaining_percent(secondary),
        five_reset_at: parse_reset_at(primary),
        seven_reset_at: parse_reset_at(secondary),
        evidence_level: evidence_level.to_string(),
        verified_at: quota
            .get("fetched_at")
            .and_then(Value::as_str)
            .map(|value| value.to_string()),
    }
}

fn cached_quota_summary(env: &Env, account: &str) -> Result<Option<CachedQuotaSummary>> {
    let resolved = resolve_account(env, account)?;
    let meta = read_metadata(&env.metadata_file(&resolved));
    if meta.email.is_empty() {
        return Ok(None);
    }
    let Some(cache_path) = quota_cache_file() else {
        return Ok(None);
    };
    let Ok(contents) = fs::read_to_string(cache_path) else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_str::<Value>(&contents) else {
        return Ok(None);
    };
    let Some(rows) = value.get("accounts").and_then(Value::as_array) else {
        return Ok(None);
    };
    let Some((row, match_kind)) = find_cached_quota_row(rows, &resolved, &meta) else {
        if let Some(account) = load_all_cliproxy_usage_snapshots(env)
            .iter()
            .flat_map(|snapshot| snapshot.accounts.iter())
            .filter_map(|account| {
                cliproxy_usage_account_match_rank(account, &resolved, &meta)
                    .map(|rank| (rank, account))
            })
            .max_by(|left, right| left.0.cmp(&right.0))
            .map(|(_, account)| account)
        {
            return Ok(Some(cliproxy_quota_summary(account, "cliproxy_merged")));
        }
        return Ok(None);
    };
    Ok(Some(cached_quota_summary_from_row(
        env, &resolved, &meta, row, match_kind,
    )))
}

#[cfg(test)]
fn account_cached_quota_state(env: &Env, account: &str) -> Result<Option<String>> {
    Ok(cached_quota_summary(env, account)?.map(|summary| summary.state))
}

fn quota_cache_file() -> Option<PathBuf> {
    env::var("CODEX_USAGE_CACHE_FILE")
        .ok()
        .map(PathBuf::from)
        .or_else(autodetect_quota_cache_file)
}

fn cliproxy_auth_dir() -> Option<PathBuf> {
    cliproxy_auth_home().map(|path| path.join("auths"))
}

fn cli_proxy_api_auth_dir() -> Option<PathBuf> {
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

fn cliproxy_snapshot_dir() -> Option<PathBuf> {
    cliproxy_auth_dir().map(|path| path.join("codex-snapshots"))
}

fn decode_jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.as_bytes())
        .ok()?;
    serde_json::from_slice::<Value>(&decoded).ok()
}

fn cliproxy_export_claims(export: &CliproxyCodexExport) -> Option<Value> {
    decode_jwt_claims(&export.id_token).or_else(|| decode_jwt_claims(&export.access_token))
}

fn cliproxy_export_auth_claims(export: &CliproxyCodexExport) -> Option<Value> {
    cliproxy_export_claims(export)
        .and_then(|claims| claims.get("https://api.openai.com/auth").cloned())
}

fn workspace_key_from_parts(id: &str, title: &str) -> String {
    let trimmed_id = id.trim();
    if !trimmed_id.is_empty() {
        format!("org:{trimmed_id}")
    } else {
        let trimmed_title = title.trim().to_ascii_lowercase();
        if trimmed_title.is_empty() {
            String::new()
        } else {
            format!("org-title:{trimmed_title}")
        }
    }
}

fn cliproxy_export_workspace_hint(export: &CliproxyCodexExport) -> WorkspaceHint {
    let Some(auth) = cliproxy_export_auth_claims(export) else {
        return WorkspaceHint::default();
    };
    let Some(orgs) = auth.get("organizations").and_then(Value::as_array) else {
        return WorkspaceHint::default();
    };
    let selected = orgs
        .iter()
        .find(|org| org.get("is_default").and_then(Value::as_bool) == Some(true))
        .or_else(|| orgs.first());
    let Some(selected) = selected else {
        return WorkspaceHint::default();
    };
    let id = selected
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let title = selected
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    WorkspaceHint {
        key: workspace_key_from_parts(&id, &title),
        title,
    }
}

fn cliproxy_export_user_id(export: &CliproxyCodexExport) -> String {
    cliproxy_export_auth_claims(export)
        .and_then(|auth| {
            auth.get("chatgpt_user_id")
                .or_else(|| auth.get("user_id"))
                .and_then(Value::as_str)
                .map(|value| value.trim().to_string())
        })
        .unwrap_or_default()
}

fn account_name_fragment(value: &str) -> String {
    let mut out = String::new();
    for ch in value.trim().chars() {
        let fragment = match ch {
            'a'..='z' | '0'..='9' => ch.to_string(),
            'A'..='Z' => ch.to_ascii_lowercase().to_string(),
            '@' => "-at-".to_string(),
            '.' => "-dot-".to_string(),
            '+' => "-plus-".to_string(),
            '_' | ' ' | '/' | ':' => "-".to_string(),
            _ => "-".to_string(),
        };
        out.push_str(&fragment);
    }
    let compact = out
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    compact.trim_matches('-').to_string()
}

fn short_workspace_suffix(workspace: &WorkspaceHint) -> String {
    let title = account_name_fragment(&workspace.title);
    let id_suffix = workspace
        .key
        .strip_prefix("org:")
        .map(|value| value.chars().take(8).collect::<String>())
        .unwrap_or_default();
    if !title.is_empty() && !id_suffix.is_empty() {
        format!("{title}-{id_suffix}")
    } else if !title.is_empty() {
        title
    } else {
        id_suffix
    }
}

fn derived_cliproxy_source_account(export: &CliproxyCodexExport, file_name: &str) -> String {
    if !export.source_account.trim().is_empty() {
        return export.source_account.trim().to_string();
    }
    let email = cliproxy_export_email(export);
    let lane_key = cliproxy_export_lane_key(export);
    let workspace = cliproxy_export_workspace_hint(export);
    let file_stem = file_name
        .strip_suffix(".json")
        .unwrap_or(file_name)
        .strip_prefix("codex-")
        .unwrap_or(file_name);
    let mut parts = Vec::new();
    let base = if !email.is_empty() {
        account_name_fragment(&email)
    } else {
        account_name_fragment(file_stem)
    };
    if !base.is_empty() {
        parts.push(base);
    }
    if !lane_key.is_empty() && lane_key != "unknown" {
        parts.push(lane_key);
    }
    let workspace_suffix = short_workspace_suffix(&workspace);
    if !workspace_suffix.is_empty() {
        parts.push(workspace_suffix);
    }
    let derived = parts.join("--");
    if derived.is_empty() {
        account_name_fragment(file_stem)
    } else {
        derived
    }
}

fn cliproxy_export_email(export: &CliproxyCodexExport) -> String {
    if !export.email.trim().is_empty() {
        export.email.trim().to_ascii_lowercase()
    } else {
        cliproxy_export_claims(export)
            .and_then(|claims| {
                claims
                    .get("email")
                    .or_else(|| {
                        claims
                            .get("https://api.openai.com/profile")
                            .and_then(Value::as_object)
                            .and_then(|profile| profile.get("email"))
                    })
                    .and_then(Value::as_str)
                    .map(|value| value.trim().to_ascii_lowercase())
            })
            .unwrap_or_default()
    }
}

fn cliproxy_export_plan_type(export: &CliproxyCodexExport) -> String {
    if !export.last_known_plan_type.trim().is_empty() {
        export.last_known_plan_type.trim().to_string()
    } else if !export.last_known_plan_tier.trim().is_empty() {
        export.last_known_plan_tier.trim().to_string()
    } else if !export.token_plan_hint.trim().is_empty() {
        export.token_plan_hint.trim().to_string()
    } else if !export.lane_key.trim().is_empty() {
        export.lane_key.trim().to_string()
    } else {
        cliproxy_export_claims(export)
            .and_then(|claims| {
                claims
                    .get("https://api.openai.com/auth")
                    .and_then(Value::as_object)
                    .and_then(|auth| auth.get("chatgpt_plan_type"))
                    .and_then(Value::as_str)
                    .map(|value| value.trim().to_string())
            })
            .unwrap_or_default()
    }
}

fn cliproxy_export_identity_key(export: &CliproxyCodexExport, email: &str) -> String {
    let explicit = export.identity_key.trim();
    if explicit.starts_with("user:") || explicit.starts_with("email:") {
        explicit.to_string()
    } else if !cliproxy_export_user_id(export).is_empty() {
        format!("user:{}", cliproxy_export_user_id(export))
    } else if !explicit.is_empty() {
        export.identity_key.trim().to_string()
    } else if !email.trim().is_empty() {
        format!("email:{}", email.trim().to_ascii_lowercase())
    } else if !export.account_id.trim().is_empty() {
        format!("account:{}", export.account_id.trim())
    } else {
        String::new()
    }
}

fn cliproxy_export_lane_key(export: &CliproxyCodexExport) -> String {
    normalize_lane_key(&cliproxy_export_plan_type(export))
}

fn cliproxy_export_confirmed_at(export: &CliproxyCodexExport) -> String {
    if !export.lane_last_confirmed_at.trim().is_empty() {
        export.lane_last_confirmed_at.trim().to_string()
    } else if !export.captured_at.trim().is_empty() {
        export.captured_at.trim().to_string()
    } else if !export.last_refresh.trim().is_empty() {
        export.last_refresh.trim().to_string()
    } else {
        Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }
}

fn cliproxy_export_has_required_auth(export: &CliproxyCodexExport) -> bool {
    !export.disabled
        && !export.access_token.trim().is_empty()
        && !export.refresh_token.trim().is_empty()
        && (!export.id_token.trim().is_empty() || !export.account_id.trim().is_empty())
}

fn read_cliproxy_export_file(path: &Path) -> Result<CliproxyCodexExport> {
    Ok(serde_json::from_str::<CliproxyCodexExport>(
        &fs::read_to_string(path)?,
    )?)
}

fn collect_cliproxy_export_paths() -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let mut seen = std::collections::BTreeSet::new();

    for auth_dir in [cliproxy_auth_dir(), cli_proxy_api_auth_dir()]
        .into_iter()
        .flatten()
    {
        if !auth_dir.exists() {
            continue;
        }
        for entry in fs::read_dir(&auth_dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().to_string();
            if !file_name.starts_with("codex-") || !file_name.ends_with(".json") {
                continue;
            }
            let path = entry.path().canonicalize().unwrap_or_else(|_| entry.path());
            if seen.insert(path.clone()) {
                paths.push(path);
            }
        }
    }

    if let Some(snapshot_dir) = cliproxy_snapshot_dir()
        && snapshot_dir.exists()
    {
        for account_dir in fs::read_dir(snapshot_dir)? {
            let account_dir = account_dir?;
            if !account_dir.file_type()?.is_dir() {
                continue;
            }
            for entry in fs::read_dir(account_dir.path())? {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    continue;
                }
                if entry.path().extension().and_then(|ext| ext.to_str()) != Some("json") {
                    continue;
                }
                let path = entry.path().canonicalize().unwrap_or_else(|_| entry.path());
                if seen.insert(path.clone()) {
                    paths.push(path);
                }
            }
        }
    }

    paths.sort();
    Ok(paths)
}

fn collect_cliproxy_lane_candidates() -> Result<Vec<(PathBuf, CliproxyCodexExport)>> {
    let mut exports = Vec::new();
    for path in collect_cliproxy_export_paths()? {
        if let Ok(export) = read_cliproxy_export_file(&path) {
            exports.push((path, export));
        }
    }
    Ok(exports)
}

fn next_lane_shadow_account_name(env: &Env, canonical_account: &str, lane_key: &str) -> String {
    let stem = format!("{canonical_account}--{lane_key}");
    if !env.account_home(&stem).exists() {
        return stem;
    }
    for ordinal in 2.. {
        let candidate = format!("{canonical_account}--{lane_key}-{ordinal}");
        if !env.account_home(&candidate).exists() {
            return candidate;
        }
    }
    unreachable!("ordinal loop should always find an unused lane shadow account name")
}

fn prune_unscoped_visible_accounts(rows: Vec<ResolvedAccountMeta>) -> Vec<ResolvedAccountMeta> {
    let mut scoped_identity_groups = std::collections::BTreeMap::<(String, String), bool>::new();
    let mut scoped_email_groups = std::collections::BTreeMap::<(String, String), bool>::new();
    for row in &rows {
        let identity_key = metadata_identity_key(&row.metadata);
        let lane_key = metadata_lane_key(&row.metadata);
        let email = row.metadata.email.trim().to_ascii_lowercase();
        if identity_key.is_empty() || lane_key.is_empty() {
            continue;
        }
        let has_scope = !metadata_workspace_key(&row.metadata).is_empty();
        scoped_identity_groups
            .entry((identity_key, lane_key))
            .and_modify(|value| *value |= has_scope)
            .or_insert(has_scope);
        if !email.is_empty() {
            scoped_email_groups
                .entry((email, metadata_lane_key(&row.metadata)))
                .and_modify(|value| *value |= has_scope)
                .or_insert(has_scope);
        }
    }
    rows.into_iter()
        .filter(|row| {
            let identity_key = metadata_identity_key(&row.metadata);
            let lane_key = metadata_lane_key(&row.metadata);
            let email = row.metadata.email.trim().to_ascii_lowercase();
            if identity_key.is_empty() || lane_key.is_empty() {
                return true;
            }
            let keep_only_scoped = scoped_identity_groups
                .get(&(identity_key, lane_key))
                .copied()
                .unwrap_or(false)
                || scoped_email_groups
                    .get(&(email, metadata_lane_key(&row.metadata)))
                    .copied()
                    .unwrap_or(false);
            !keep_only_scoped || !metadata_workspace_key(&row.metadata).is_empty()
        })
        .collect()
}

fn import_cliproxy_lane_shadow_root(
    env: &Env,
    export: &CliproxyCodexExport,
    canonical_account: &str,
    canonical_meta: &Metadata,
    target_account: &str,
) -> Result<()> {
    let auth_path = env.auth_file(target_account);
    let meta_path = env.metadata_file(target_account);
    if auth_path.exists() {
        bail!("target auth already exists for {}", target_account);
    }
    if let Some(parent) = auth_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(
        &auth_path,
        format!(
            "{}\n",
            serde_json::to_string_pretty(&cdx_auth_payload_from_cliproxy(export))?
        ),
    )?;
    ensure_owner_only_file(&auth_path)?;

    let email = if canonical_meta.email.trim().is_empty() {
        cliproxy_export_email(export)
    } else {
        canonical_meta.email.trim().to_ascii_lowercase()
    };
    let lane_key = cliproxy_export_lane_key(export);
    let plan_type = cliproxy_export_plan_type(export);
    let confirmed_at = cliproxy_export_confirmed_at(export);
    let workspace = cliproxy_export_workspace_hint(export);
    let label = if canonical_meta.label.trim().is_empty() {
        cliproxy_account_label(export)
    } else {
        canonical_meta.label.trim().to_string()
    };
    let identity_key = if canonical_meta.identity_key.trim().is_empty() {
        format!("email:{email}")
    } else {
        canonical_meta.identity_key.trim().to_string()
    };
    let lane_source = if !export.captured_at.trim().is_empty() {
        "cliproxy_snapshot".to_string()
    } else {
        "cliproxy_lane_import".to_string()
    };
    let mut metadata = Metadata {
        label,
        email,
        account_id: export.account_id.trim().to_string(),
        auth_source: "cliproxy_import".to_string(),
        imported_from: "cli-proxy-plus".to_string(),
        identity_key,
        workspace_key: workspace.key.clone(),
        workspace_title: workspace.title.clone(),
        lane_key: lane_key.clone(),
        lane_source: lane_source.clone(),
        lane_last_confirmed_at: confirmed_at.clone(),
        entitlements: Vec::new(),
        last_known_plan_tier: lane_key.clone(),
        note: String::new(),
        favorite: false,
        last_used_machine: String::new(),
        last_used_at: String::new(),
        last_known_plan_type: plan_type.clone(),
        last_plan_seen_at: confirmed_at.clone(),
        free_plan_since: String::new(),
        route_blocked_reason: String::new(),
    };
    upsert_metadata_entitlement(
        &mut metadata,
        &lane_key,
        &workspace,
        &lane_source,
        &confirmed_at,
        &plan_type,
    );
    write_metadata(&meta_path, &metadata)?;
    update_metadata_map(&meta_path, |object| {
        object.insert("plan".to_string(), Value::String(plan_type.clone()));
        object.insert(
            "imported_from".to_string(),
            Value::String("cli-proxy-plus".to_string()),
        );
        object.insert(
            "imported_lane_from".to_string(),
            Value::String(canonical_account.to_string()),
        );
        object.insert(
            "import_source".to_string(),
            Value::String(export.source.trim().to_string()),
        );
        object.insert(
            "import_source_path".to_string(),
            Value::String(export.source_path.trim().to_string()),
        );
        object.insert(
            "source_account".to_string(),
            Value::String(canonical_account.to_string()),
        );
        if !workspace.key.is_empty() {
            object.insert(
                "workspace_key".to_string(),
                Value::String(workspace.key.clone()),
            );
        }
        if !workspace.title.is_empty() {
            object.insert(
                "workspace_title".to_string(),
                Value::String(workspace.title.clone()),
            );
        }
    })?;
    Ok(())
}

fn materialize_cliproxy_lane_roots(env: &Env) -> Result<Vec<String>> {
    if cliproxy_auth_dir().is_none() && cli_proxy_api_auth_dir().is_none() {
        return Ok(Vec::new());
    }
    let exports = collect_cliproxy_lane_candidates()?;
    let mut existing = existing_accounts_by_identity(env)?;
    let mut imported = Vec::new();

    for (path, export) in exports {
        if !cliproxy_export_has_required_auth(&export) {
            continue;
        }
        let lane_key = cliproxy_export_lane_key(&export);
        if lane_key.is_empty() || lane_key == "unknown" || lane_key == "free" {
            continue;
        }
        let email = cliproxy_export_email(&export);
        if email.is_empty() {
            continue;
        }

        let file_name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("codex-export.json");
        let source_account = derived_cliproxy_source_account(&export, file_name);
        let workspace = cliproxy_export_workspace_hint(&export);
        let canonical = if env.auth_file(&source_account).exists() {
            Some(source_account.clone())
        } else {
            existing
                .iter()
                .find(|(_, meta)| {
                    meta.email.eq_ignore_ascii_case(&email)
                        && metadata_workspace_key(meta) == workspace.key
                })
                .map(|(account, _)| account.clone())
                .or_else(|| {
                    existing
                        .iter()
                        .find(|(_, meta)| {
                            meta.email.eq_ignore_ascii_case(&email)
                                && metadata_workspace_key(meta).is_empty()
                        })
                        .map(|(account, _)| account.clone())
                })
        };
        let Some(canonical_account) = canonical else {
            continue;
        };
        let canonical_meta = read_metadata(&env.metadata_file(&canonical_account));
        let identity_key = metadata_identity_key(&canonical_meta);
        let canonical_lane = metadata_lane_key(&canonical_meta);
        let canonical_auth_source = canonical_meta.auth_source.trim().to_ascii_lowercase();
        let declared_lanes = normalized_metadata_entitlements(&canonical_meta)
            .into_iter()
            .map(|entitlement| entitlement.lane_key)
            .collect::<std::collections::BTreeSet<_>>();
        if identity_key.is_empty() || canonical_lane == lane_key {
            continue;
        }
        if matches!(
            canonical_auth_source.as_str(),
            "fresh_login" | "native_login"
        ) {
            continue;
        }
        if declared_lanes.len() <= 1 {
            continue;
        }
        if matches!(canonical_lane.as_str(), "unknown" | "free")
            || canonical_meta.route_blocked_reason.trim() == "free_plan"
        {
            continue;
        }
        if existing.iter().any(|(_, meta)| {
            metadata_identity_key(meta) == identity_key
                && metadata_lane_key(meta) == lane_key
                && metadata_workspace_key(meta) == workspace.key
        }) {
            continue;
        }

        let target_account = next_lane_shadow_account_name(env, &canonical_account, &lane_key);
        import_cliproxy_lane_shadow_root(
            env,
            &export,
            &canonical_account,
            &canonical_meta,
            &target_account,
        )?;
        existing.push((
            target_account.clone(),
            read_metadata(&env.metadata_file(&target_account)),
        ));
        imported.push(target_account);
    }

    Ok(imported)
}

fn cliproxy_matches_filters(export: &CliproxyCodexExport, filters: &[String]) -> bool {
    if filters.is_empty() {
        return true;
    }
    let email = cliproxy_export_email(export);
    let source_account = if export.source_account.trim().is_empty() {
        String::new()
    } else {
        export.source_account.to_ascii_lowercase()
    };
    filters.iter().all(|filter| {
        let needle = filter.trim().to_ascii_lowercase();
        !needle.is_empty()
            && (source_account.contains(&needle)
                || email.contains(&needle)
                || export.label.to_ascii_lowercase().contains(&needle))
    })
}

fn cliproxy_account_label(export: &CliproxyCodexExport) -> String {
    let label = export.label.trim();
    if !label.is_empty() {
        label.to_string()
    } else {
        let email = cliproxy_export_email(export);
        if !email.is_empty() {
            email
        } else if !export.source_account.trim().is_empty() {
            export.source_account.trim().to_string()
        } else {
            "unknown".to_string()
        }
    }
}

fn cdx_auth_payload_from_cliproxy(export: &CliproxyCodexExport) -> Value {
    let token_id_value = if export.id_token.trim().is_empty() {
        export.access_token.trim()
    } else {
        export.id_token.trim()
    };
    json!({
        "OPENAI_API_KEY": Value::Null,
        "auth_mode": if export.auth_mode.trim().is_empty() { "chatgpt" } else { export.auth_mode.trim() },
        "last_refresh": export.last_refresh.trim(),
        "tokens": {
            "access_token": export.access_token.trim(),
            "refresh_token": export.refresh_token.trim(),
            "id_token": token_id_value,
            "account_id": export.account_id.trim(),
        }
    })
}

fn existing_accounts_by_identity(env: &Env) -> Result<Vec<(String, Metadata)>> {
    let mut rows = Vec::new();
    for account in list_accounts(env)? {
        rows.push((account.clone(), read_metadata(&env.metadata_file(&account))));
    }
    Ok(rows)
}

fn cliproxy_export_record_key(export: &CliproxyCodexExport, email: &str) -> String {
    let identity_key = cliproxy_export_identity_key(export, email);
    let lane_key = cliproxy_export_lane_key(export);
    let workspace = cliproxy_export_workspace_hint(export);
    if identity_key.is_empty() {
        String::new()
    } else if workspace.key.is_empty() {
        format!("{identity_key}::{lane_key}")
    } else {
        format!("{identity_key}::{}::{lane_key}", workspace.key)
    }
}

fn classify_cliproxy_export(
    env: &Env,
    existing: &[(String, Metadata)],
    export: &CliproxyCodexExport,
    file_name: &str,
) -> CliproxyImportRow {
    let email = cliproxy_export_email(export);
    let source_account = derived_cliproxy_source_account(export, file_name);
    let identity_key = cliproxy_export_identity_key(export, &email);
    let record_key = cliproxy_export_record_key(export, &email);
    let workspace = cliproxy_export_workspace_hint(export);
    let export_lane = cliproxy_export_lane_key(export);

    if export.disabled
        || export.access_token.trim().is_empty()
        || export.refresh_token.trim().is_empty()
        || (export.id_token.trim().is_empty() && export.account_id.trim().is_empty())
        || source_account.is_empty()
    {
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Stale,
            existing_account: None,
            imported_account: None,
            reason: "missing required auth fields or disabled export".to_string(),
        };
    }

    if export_lane == "free"
        && !email.is_empty()
        && existing.iter().any(|(_, meta)| {
            meta.email.eq_ignore_ascii_case(&email)
                && matches!(
                    meta.auth_source.trim().to_ascii_lowercase().as_str(),
                    "fresh_login" | "native_login"
                )
                && lane_is_paid(&metadata_lane_key(meta))
        })
    {
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Stale,
            existing_account: None,
            imported_account: None,
            reason: "stale free export superseded by fresh paid account".to_string(),
        };
    }

    if account_is_lane_shadow(&source_account)
        && !email.is_empty()
        && existing.iter().any(|(_, meta)| {
            meta.email.eq_ignore_ascii_case(&email)
                && matches!(
                    meta.auth_source.trim().to_ascii_lowercase().as_str(),
                    "fresh_login" | "native_login"
                )
                && lane_is_paid(&metadata_lane_key(meta))
        })
    {
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Stale,
            existing_account: None,
            imported_account: None,
            reason: "stale lane-shadow export superseded by fresh paid account".to_string(),
        };
    }

    if env.auth_file(&source_account).exists() {
        let existing_meta = read_metadata(&env.metadata_file(&source_account));
        let existing_identity = metadata_identity_key(&existing_meta);
        if (!record_key.is_empty() && metadata_record_key(&existing_meta) == record_key)
            || (!identity_key.is_empty()
                && existing_identity == identity_key
                && metadata_workspace_key(&existing_meta) == workspace.key
                && metadata_lane_key(&existing_meta) == export_lane)
            || (!email.is_empty()
                && existing_meta.email.eq_ignore_ascii_case(&email)
                && metadata_workspace_key(&existing_meta) == workspace.key
                && metadata_lane_key(&existing_meta) == export_lane)
        {
            return CliproxyImportRow {
                file: file_name.to_string(),
                source_account,
                email,
                disposition: CliproxyImportDisposition::Managed,
                existing_account: Some(export.source_account.trim().to_string()),
                imported_account: None,
                reason: "already managed by cdx".to_string(),
            };
        }
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Conflict,
            existing_account: Some(export.source_account.trim().to_string()),
            imported_account: None,
            reason: "source_account path already exists with different identity".to_string(),
        };
    }

    if !record_key.is_empty()
        && let Some((account, _)) = existing
            .iter()
            .find(|(_, meta)| metadata_record_key(meta) == record_key)
    {
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Managed,
            existing_account: Some(account.clone()),
            imported_account: None,
            reason: "matching identity, workspace, and lane already managed by cdx".to_string(),
        };
    }

    if !identity_key.is_empty()
        && let Some((account, _)) = existing.iter().find(|(_, meta)| {
            metadata_identity_key(meta) == identity_key
                && metadata_workspace_key(meta) == workspace.key
                && metadata_lane_key(meta) == export_lane
        })
    {
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Managed,
            existing_account: Some(account.clone()),
            imported_account: None,
            reason: "matching identity/workspace lane already managed by cdx".to_string(),
        };
    }

    if !email.is_empty()
        && let Some((account, meta)) = existing.iter().find(|(_, meta)| {
            meta.email.eq_ignore_ascii_case(&email)
                && metadata_workspace_key(meta) == workspace.key
                && metadata_lane_key(meta) == export_lane
        })
    {
        let conflicting_account_id = !export.account_id.trim().is_empty()
            && !meta.account_id.trim().is_empty()
            && meta.account_id.trim() != export.account_id.trim()
            && !identity_key.starts_with("user:")
            && workspace.key.is_empty();
        if conflicting_account_id {
            return CliproxyImportRow {
                file: file_name.to_string(),
                source_account,
                email,
                disposition: CliproxyImportDisposition::Conflict,
                existing_account: Some(account.clone()),
                imported_account: None,
                reason: "matching email/lane has different account_id in cdx".to_string(),
            };
        }
        return CliproxyImportRow {
            file: file_name.to_string(),
            source_account,
            email,
            disposition: CliproxyImportDisposition::Managed,
            existing_account: Some(account.clone()),
            imported_account: None,
            reason: if metadata_record_key(meta) == record_key {
                "matching email already managed by cdx".to_string()
            } else {
                "matching email/workspace lane already managed by cdx".to_string()
            },
        };
    }

    CliproxyImportRow {
        file: file_name.to_string(),
        source_account,
        email,
        disposition: CliproxyImportDisposition::New,
        existing_account: None,
        imported_account: None,
        reason: "new cliproxy codex export".to_string(),
    }
}

fn import_cliproxy_export(env: &Env, export: &CliproxyCodexExport, account: &str) -> Result<()> {
    let auth_path = env.auth_file(account);
    let meta_path = env.metadata_file(account);
    if auth_path.exists() {
        bail!("target auth already exists for {}", account);
    }
    if let Some(parent) = auth_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(
        &auth_path,
        format!(
            "{}\n",
            serde_json::to_string_pretty(&cdx_auth_payload_from_cliproxy(export))?
        ),
    )?;
    ensure_owner_only_file(&auth_path)?;

    let email = cliproxy_export_email(export);
    let plan_type = cliproxy_export_plan_type(export);
    let lane_key = cliproxy_export_lane_key(export);
    let identity_key = cliproxy_export_identity_key(export, &email);
    let workspace = cliproxy_export_workspace_hint(export);
    let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut metadata = Metadata {
        label: cliproxy_account_label(export),
        email,
        account_id: export.account_id.trim().to_string(),
        auth_source: "cliproxy_import".to_string(),
        imported_from: "cli-proxy-plus".to_string(),
        identity_key,
        workspace_key: workspace.key.clone(),
        workspace_title: workspace.title.clone(),
        lane_key: lane_key.clone(),
        lane_source: if export.lane_source.trim().is_empty() {
            "cliproxy_import".to_string()
        } else {
            export.lane_source.trim().to_string()
        },
        lane_last_confirmed_at: if export.lane_last_confirmed_at.trim().is_empty() {
            now.clone()
        } else {
            export.lane_last_confirmed_at.trim().to_string()
        },
        last_known_plan_tier: lane_key.clone(),
        note: "imported from cli-proxy-plus".to_string(),
        favorite: false,
        last_used_machine: String::new(),
        last_used_at: String::new(),
        last_known_plan_type: plan_type.clone(),
        last_plan_seen_at: now.clone(),
        free_plan_since: String::new(),
        route_blocked_reason: String::new(),
        entitlements: Vec::new(),
    };
    if !lane_key.is_empty() && lane_key != "unknown" {
        let lane_source = metadata.lane_source.clone();
        let lane_last_confirmed_at = metadata.lane_last_confirmed_at.clone();
        upsert_metadata_entitlement(
            &mut metadata,
            &lane_key,
            &workspace,
            &lane_source,
            &lane_last_confirmed_at,
            &plan_type,
        );
    }
    write_metadata(&meta_path, &metadata)?;
    update_metadata_map(&meta_path, |object| {
        object.insert(
            "name".to_string(),
            Value::String(export.name.trim().to_string()),
        );
        object.insert("plan".to_string(), Value::String(plan_type.clone()));
        object.insert(
            "auth_source".to_string(),
            Value::String("cliproxy_import".to_string()),
        );
        object.insert(
            "imported_from".to_string(),
            Value::String("cli-proxy-plus".to_string()),
        );
        object.insert("imported_at".to_string(), Value::String(now.clone()));
        object.insert(
            "owner_machine".to_string(),
            Value::String(current_machine()),
        );
        object.insert(
            "source_account".to_string(),
            Value::String(account.to_string()),
        );
        object.insert(
            "import_source".to_string(),
            Value::String(export.source.trim().to_string()),
        );
        object.insert(
            "import_source_path".to_string(),
            Value::String(export.source_path.trim().to_string()),
        );
        if !workspace.key.is_empty() {
            object.insert(
                "workspace_key".to_string(),
                Value::String(workspace.key.clone()),
            );
        }
        if !workspace.title.is_empty() {
            object.insert(
                "workspace_title".to_string(),
                Value::String(workspace.title.clone()),
            );
        }
    })?;
    Ok(())
}

fn run_import_cliproxy(
    env: &Env,
    apply: bool,
    json_output: bool,
    account_filters: Vec<String>,
) -> Result<ExitCode> {
    let (auth_dirs, rows) = collect_cliproxy_import_rows(env, apply, &account_filters)?;

    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "apply": apply,
                "auth_dirs": auth_dirs,
                "rows": rows,
            }))?
        );
        return Ok(ExitCode::SUCCESS);
    }

    println!(
        "{} Codex auth exports from {}",
        if apply {
            "Imported/reconciled"
        } else {
            "Scanned"
        },
        auth_dirs
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    for row in &rows {
        let target = row
            .imported_account
            .as_ref()
            .or(row.existing_account.as_ref())
            .cloned()
            .unwrap_or_else(|| "-".to_string());
        println!(
            "{:9} {:35} {:30} {}",
            format!("{:?}", row.disposition).to_ascii_lowercase(),
            row.source_account,
            target,
            row.reason
        );
    }
    if !apply {
        println!("Run with --apply to import rows classified as new.");
    }
    Ok(ExitCode::SUCCESS)
}

fn collect_cliproxy_import_rows(
    env: &Env,
    apply: bool,
    account_filters: &[String],
) -> Result<(Vec<PathBuf>, Vec<CliproxyImportRow>)> {
    let mut auth_dirs = Vec::new();
    if let Some(path) = cliproxy_auth_dir() {
        auth_dirs.push(path);
    }
    if let Some(path) = cli_proxy_api_auth_dir() {
        auth_dirs.push(path);
    }
    if auth_dirs.is_empty() {
        bail!(
            "Codex auth export dirs not found; set CLIPROXY_HOME or ensure ~/.cli-proxy-api exists"
        );
    }
    let mut rows = Vec::new();
    let mut existing = existing_accounts_by_identity(env)?;

    for path in collect_cliproxy_export_paths()? {
        let file_name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("codex-export.json")
            .to_string();
        let export = match serde_json::from_str::<CliproxyCodexExport>(&fs::read_to_string(&path)?)
        {
            Ok(export) => export,
            Err(_) => {
                rows.push(CliproxyImportRow {
                    file: file_name,
                    source_account: String::new(),
                    email: String::new(),
                    disposition: CliproxyImportDisposition::Stale,
                    existing_account: None,
                    imported_account: None,
                    reason: "invalid cliproxy codex export".to_string(),
                });
                continue;
            }
        };
        if !cliproxy_matches_filters(&export, account_filters) {
            continue;
        }
        let mut row = classify_cliproxy_export(env, &existing, &export, &file_name);
        if apply && row.disposition == CliproxyImportDisposition::New {
            import_cliproxy_export(env, &export, &row.source_account)?;
            row.imported_account = Some(row.source_account.clone());
            existing.push((
                row.source_account.clone(),
                read_metadata(&env.metadata_file(&row.source_account)),
            ));
        }
        rows.push(row);
    }

    rows.sort_by(|left, right| {
        left.source_account
            .cmp(&right.source_account)
            .then_with(|| left.file.cmp(&right.file))
    });

    Ok((auth_dirs, rows))
}

fn auto_import_cliproxy_new_accounts(
    env: &Env,
    account_filters: Vec<String>,
) -> Result<Vec<CliproxyImportRow>> {
    let (_, rows) = collect_cliproxy_import_rows(env, true, &account_filters)?;
    Ok(rows)
}

fn quota_cache_max_age_seconds() -> u64 {
    env::var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(75)
}

fn quota_prewarm_cooldown_seconds() -> i64 {
    env::var("CODEX_QUOTA_PREWARM_COOLDOWN_SECONDS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(20)
}

fn runtime_cleanup_cooldown_seconds() -> i64 {
    env::var("CODEX_RUNTIME_CLEANUP_COOLDOWN_SECONDS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(45)
}

fn quota_cache_is_fresh(path: &Path) -> bool {
    let max_age = quota_cache_max_age_seconds();
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    let Ok(age) = modified.elapsed() else {
        return false;
    };
    age.as_secs() <= max_age
}

fn quota_prewarm_state_path(env: &Env) -> PathBuf {
    env.global_cache_dir.join("quota-prewarm.json")
}

fn runtime_cleanup_state_path(env: &Env) -> PathBuf {
    env.global_cache_dir.join("runtime-cleanup.json")
}

fn load_quota_prewarm_state(path: &Path) -> Option<QuotaPrewarmState> {
    let contents = fs::read_to_string(path).ok()?;
    serde_json::from_str(&contents).ok()
}

fn load_runtime_cleanup_state(path: &Path) -> Option<RuntimeCleanupState> {
    let contents = fs::read_to_string(path).ok()?;
    serde_json::from_str(&contents).ok()
}

fn quota_prewarm_recent(path: &Path) -> bool {
    let Some(state) = load_quota_prewarm_state(path) else {
        return false;
    };
    let Some(started_at) = parse_rfc3339_utc(&state.started_at) else {
        return false;
    };
    Utc::now()
        .signed_duration_since(started_at)
        .num_seconds()
        .max(0)
        < quota_prewarm_cooldown_seconds()
}

fn runtime_cleanup_recent(path: &Path) -> bool {
    let Some(state) = load_runtime_cleanup_state(path) else {
        return false;
    };
    let Some(started_at) = parse_rfc3339_utc(&state.started_at) else {
        return false;
    };
    Utc::now()
        .signed_duration_since(started_at)
        .num_seconds()
        .max(0)
        < runtime_cleanup_cooldown_seconds()
}

fn maybe_start_runtime_cleanup(env: &Env, trigger_source: &str) -> Result<bool> {
    let binary = env::current_exe().context("resolve codex-account binary for runtime cleanup")?;
    maybe_start_runtime_cleanup_with_binary(env, &binary, trigger_source)
}

fn maybe_start_runtime_cleanup_with_binary(
    env: &Env,
    binary: &Path,
    trigger_source: &str,
) -> Result<bool> {
    let state_path = runtime_cleanup_state_path(env);
    if runtime_cleanup_recent(&state_path) {
        return Ok(false);
    }
    if let Some(parent) = state_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut command = Command::new(binary);
    command
        .arg("runtime-cleanup")
        .arg("--quiet")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let Ok(child) = command.spawn() else {
        return Ok(false);
    };
    let state = RuntimeCleanupState {
        started_at: now_rfc3339(),
        pid: Some(child.id()),
        trigger_source: trigger_source.to_string(),
    };
    fs::write(
        &state_path,
        format!("{}\n", serde_json::to_string_pretty(&state)?),
    )?;
    Ok(true)
}

fn maybe_start_quota_prewarm(env: &Env) -> Result<bool> {
    let Some(quota_bin) = quota_tool() else {
        return Ok(false);
    };
    if !quota_bin.exists() {
        return Ok(false);
    }
    let Some(cache_path) = quota_cache_file() else {
        return Ok(false);
    };
    if quota_cache_is_fresh(&cache_path) {
        return Ok(false);
    }

    let state_path = quota_prewarm_state_path(env);
    if quota_prewarm_recent(&state_path) {
        return Ok(false);
    }
    if let Some(parent) = state_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut command = Command::new(&quota_bin);
    command
        .arg("--all")
        .arg("--json")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let Ok(child) = command.spawn() else {
        return Ok(false);
    };
    let state = QuotaPrewarmState {
        started_at: now_rfc3339(),
        pid: Some(child.id()),
    };
    fs::write(
        &state_path,
        format!("{}\n", serde_json::to_string_pretty(&state)?),
    )?;
    Ok(true)
}

fn should_use_active_account_for_smart_resume(env: &Env, account: &str) -> Result<bool> {
    let summary = cached_or_missing_app_server_probe(env, account)
        .as_ref()
        .and_then(app_server_quota_summary_from_probe)
        .map(Some)
        .unwrap_or(cached_quota_summary(env, account)?);
    Ok(summary.as_ref().is_some_and(|summary| {
        matches!(summary.state.as_str(), "OK" | "WARN")
            && matches!(
                summary.evidence_level.as_str(),
                "app_server_live" | "live_verified" | "fallback_verified"
            )
    }))
}

fn smart_resume_candidate_from_row(row: &PickerRow) -> Option<SmartResumeCandidate> {
    if !row.smart_resume_eligible {
        return None;
    }
    let state_rank = match row.state.as_str() {
        "OK" => 0,
        "WARN" => 1,
        _ => return None,
    };
    Some((
        row.account.clone(),
        state_rank,
        -row.five_remaining.max(-1),
        -row.seven_remaining.max(-1),
        -row.learned_score,
        -row.live_pressure_score,
        if row.favorite { 0 } else { 1 },
        row.acct.to_ascii_lowercase(),
    ))
}

fn pick_best_smart_resume_candidate<I>(rows: I) -> Option<String>
where
    I: IntoIterator<Item = SmartResumeCandidate>,
{
    let mut best: Option<SmartResumeCandidate> = None;
    for candidate in rows {
        if best.as_ref().is_none_or(|current| {
            candidate.1 < current.1
                || (
                    candidate.1,
                    candidate.2,
                    candidate.3,
                    candidate.4,
                    candidate.5,
                    candidate.6,
                    &candidate.7,
                ) < (
                    current.1, current.2, current.3, current.4, current.5, current.6, &current.7,
                )
        }) {
            best = Some(candidate);
        }
    }
    best.map(|candidate| candidate.0)
}

fn best_sibling_lane_for_smart_resume(env: &Env, account: &str) -> Result<Option<String>> {
    let resolved = resolve_account(env, account)?;
    let meta = read_metadata(&env.metadata_file(&resolved));
    let identity_key = metadata_identity_key(&meta);
    let lane_key = metadata_lane_key(&meta);
    if identity_key.is_empty() {
        return Ok(None);
    }

    let state = build_picker_state(env)?;
    Ok(pick_best_smart_resume_candidate(
        state
            .rows
            .into_iter()
            .filter(|row| row.account != resolved)
            .filter(|row| row.identity_key == identity_key && row.lane_key != lane_key)
            .filter_map(|row| smart_resume_candidate_from_row(&row)),
    ))
}

fn best_account_for_smart_resume(env: &Env) -> Result<Option<String>> {
    let state = build_picker_state(env)?;
    Ok(pick_best_smart_resume_candidate(
        state
            .rows
            .into_iter()
            .filter_map(|row| smart_resume_candidate_from_row(&row)),
    ))
}

fn normalize_resume_args(env: &Env, args: &[OsString]) -> Result<(Option<String>, Vec<OsString>)> {
    if args.is_empty() {
        return Ok((None, Vec::new()));
    }
    let target = args[0].to_string_lossy().to_string();
    if target.starts_with('-') {
        return Ok((None, args.to_vec()));
    }
    let resolved = resolve_resume_target_id(env, &target)?;
    if resolved.is_empty() {
        if is_full_session_id(&target) {
            bail!("unknown session id: {target}");
        }
        return Ok((None, args.to_vec()));
    }
    let mut normalized = vec![OsString::from(resolved.clone())];
    normalized.extend_from_slice(&args[1..]);
    Ok((Some(resolved), normalized))
}

fn run_resume(env: &Env, account: &str, args: Vec<OsString>) -> Result<ExitCode> {
    if args.is_empty() {
        return run_codex_command(env, account, None, true, &[OsString::from("resume")]);
    }
    let (explicit_session_id, normalized_args) = normalize_resume_args(env, &args)?;
    let mut command_args = vec![OsString::from("resume")];
    command_args.extend(normalized_args);
    run_codex_command(
        env,
        account,
        explicit_session_id.as_deref(),
        true,
        &command_args,
    )
}

fn run_smart_resume(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let _ = maybe_start_quota_prewarm(env);
    if let Some(first) = args.first() {
        let target = first.to_string_lossy().to_string();
        if !target.starts_with('-')
            && let Some((session_id, account)) = resolve_pinned_resume(env, &target)?
        {
            let mut rest = vec![OsString::from(session_id)];
            rest.extend_from_slice(&args[1..]);
            return run_resume(env, &account, rest);
        }
    }
    if let Some(active) = active_account(env)
        && should_use_active_account_for_smart_resume(env, &active)?
    {
        return run_resume(env, &active, args);
    }
    if let Some(active) = active_account(env)
        && let Some(sibling_lane) = best_sibling_lane_for_smart_resume(env, &active)?
    {
        return run_resume(env, &sibling_lane, args);
    }
    if let Some(best) = best_account_for_smart_resume(env)? {
        return run_resume(env, &best, args);
    }
    run_repick_resume(env, args)
}

fn run_pick(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let _ = maybe_start_quota_prewarm(env);
    let account = pick_account_interactive(env)?;
    run_codex_command(env, &account, None, true, &args)
}

fn run_repick_resume(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let _ = maybe_start_quota_prewarm(env);
    let account = pick_account_interactive(env)?;
    run_resume(env, &account, args)
}

fn run_shell(env: &Env, account: &str) -> Result<ExitCode> {
    let resolved = resolve_account(env, account)?;
    ensure_home(env, &resolved)?;
    ensure_shared_config(env, &resolved)?;
    ensure_shared_runtime_home(env, &resolved)?;
    set_marker(&env.active_account_file, &resolved)?;
    set_marker(&env.touched_account_file, &resolved)?;
    let shell = preferred_interactive_shell()?;
    let home_dir = env.account_home(&resolved);

    match shell.as_str() {
        "zsh" => {
            let zdotdir = ensure_account_shell_zdotdir(env, &resolved)?;
            let mut command = Command::new(which::which("zsh")?);
            command.arg("-i");
            command.env("HOME", &home_dir);
            command.env("REAL_HOME", &env.base_home);
            command.env("ZDOTDIR", zdotdir);
            command.env("XDG_CONFIG_HOME", env.base_home.join(".config"));
            command.env("GH_CONFIG_DIR", env.base_home.join(".config/gh"));
            command.env("HISTFILE", home_dir.join(".zsh_history"));
            command.env("XDG_CACHE_HOME", env.base_home.join(".cache"));
            command.env("XDG_DATA_HOME", env.base_home.join(".local/share"));
            command.env("XDG_STATE_HOME", env.base_home.join(".local/state"));
            if let Ok(sock) = env::var("SSH_AUTH_SOCK") {
                command.env("SSH_AUTH_SOCK", sock);
            }
            let status = command.status()?;
            Ok(exit_code(status.code()))
        }
        "bash" => {
            let rcfile = ensure_account_shell_bashrc(env, &resolved)?;
            let mut command = Command::new(which::which("bash")?);
            command.arg("--rcfile").arg(rcfile).arg("-i");
            command.env("HOME", &home_dir);
            command.env("REAL_HOME", &env.base_home);
            command.env("XDG_CONFIG_HOME", env.base_home.join(".config"));
            command.env("GH_CONFIG_DIR", env.base_home.join(".config/gh"));
            command.env("HISTFILE", home_dir.join(".bash_history"));
            command.env("XDG_CACHE_HOME", env.base_home.join(".cache"));
            command.env("XDG_DATA_HOME", env.base_home.join(".local/share"));
            command.env("XDG_STATE_HOME", env.base_home.join(".local/state"));
            if let Ok(sock) = env::var("SSH_AUTH_SOCK") {
                command.env("SSH_AUTH_SOCK", sock);
            }
            let status = command.status()?;
            Ok(exit_code(status.code()))
        }
        "pwsh" | "powershell" => {
            let shell_bin = which::which(&shell)?;
            let mut command = Command::new(shell_bin);
            command.arg("-NoLogo");
            command.env("HOME", &home_dir);
            command.env("REAL_HOME", &env.base_home);
            command.env("USERPROFILE", &home_dir);
            command.env("APPDATA", home_dir.join("AppData/Roaming"));
            command.env("LOCALAPPDATA", home_dir.join("AppData/Local"));
            command.env("XDG_CONFIG_HOME", env.base_home.join(".config"));
            command.env("XDG_CACHE_HOME", env.base_home.join(".cache"));
            command.env("XDG_DATA_HOME", env.base_home.join(".local/share"));
            command.env("XDG_STATE_HOME", env.base_home.join(".local/state"));
            command.env("GH_CONFIG_DIR", env.base_home.join(".config/gh"));
            if let Ok(sock) = env::var("SSH_AUTH_SOCK") {
                command.env("SSH_AUTH_SOCK", sock);
            }
            let status = command.status()?;
            Ok(exit_code(status.code()))
        }
        other => bail!("unsupported shell {other}"),
    }
}

fn run_sessions(env: &Env, account: Option<&str>) -> Result<ExitCode> {
    let mut args = vec![OsString::from("sessions")];
    if let Some(account) = account {
        let resolved = resolve_account(env, account)?;
        set_marker(&env.touched_account_file, &resolved)?;
        args.push(OsString::from(resolved));
    }
    fallback_to_legacy(env, args)
}

fn run_panel(env: &Env) -> Result<ExitCode> {
    let panel = find_panel_binary(env)?;
    let status = Command::new(panel)
        .arg(wrapper_binary_for_panel(env)?)
        .status()
        .context("failed to launch cdx-panel")?;
    Ok(exit_code(status.code()))
}

fn wrapper_binary_for_panel(env: &Env) -> Result<PathBuf> {
    let current = current_binary()?;
    if current.file_name().and_then(|name| name.to_str()) == Some("codex-account") {
        Ok(current)
    } else {
        find_rust_binary(env, "codex-account")
    }
}

fn find_panel_binary(_env: &Env) -> Result<PathBuf> {
    if let Ok(value) = env::var("CODEX_PANEL_BIN") {
        let path = PathBuf::from(value);
        if path.exists() {
            return Ok(path);
        }
    }
    if let Some(repo_root) = detect_repo_root()? {
        for candidate in [
            repo_root
                .join("target")
                .join("release")
                .join(binary_name("cdx-panel")),
            repo_root
                .join("target")
                .join("debug")
                .join(binary_name("cdx-panel")),
            repo_root.join("bin").join("cdx-panel"),
        ] {
            if candidate.exists() {
                return Ok(candidate);
            }
        }
    }
    which::which("cdx-panel").context("failed to locate cdx-panel")
}

fn install(env: &Env, args: &InstallArgs) -> Result<()> {
    let repo_root = detect_repo_root()?
        .ok_or_else(|| anyhow!("codex-account install must run from a repo checkout"))?;
    build_release_binaries(&repo_root)?;
    let target = resolve_install_target(env, args)?;
    let bin_dir = target.bin_dir.clone();
    fs::create_dir_all(&bin_dir)?;

    let cdx_bin = repo_root
        .join("target")
        .join("release")
        .join(binary_name("cdx"));
    let cdxr_bin = repo_root
        .join("target")
        .join("release")
        .join(binary_name("cdxr"));
    let codex_account_bin = repo_root
        .join("target")
        .join("release")
        .join(binary_name("codex-account"));
    let codex_auth_bin = repo_root
        .join("target")
        .join("release")
        .join(binary_name("codex-auth"));
    let codex_session_bin = repo_root
        .join("target")
        .join("release")
        .join(binary_name("codex-session"));
    let cdx_panel_bin = repo_root
        .join("target")
        .join("release")
        .join(binary_name("cdx-panel"));
    let droid_account_bin = repo_root
        .join("target")
        .join("release")
        .join(binary_name("droid-account"));

    link_or_copy(&cdx_bin, &bin_dir.join(binary_name("cdx")))?;
    link_or_copy(&cdxr_bin, &bin_dir.join(binary_name("cdxr")))?;
    link_or_copy(
        &codex_account_bin,
        &bin_dir.join(binary_name("codex-account")),
    )?;
    link_or_copy(&codex_auth_bin, &bin_dir.join(binary_name("codex-auth")))?;
    link_or_copy(
        &codex_session_bin,
        &bin_dir.join(binary_name("codex-session")),
    )?;
    link_or_copy(&cdx_panel_bin, &bin_dir.join(binary_name("cdx-panel")))?;
    link_or_copy(
        &droid_account_bin,
        &bin_dir.join(binary_name("droid-account")),
    )?;

    let installed_cdx = bin_dir.join(binary_name("cdx"));
    let installed_cdxr = bin_dir.join(binary_name("cdxr"));
    let installed_codex_account = bin_dir.join(binary_name("codex-account"));
    let installed_codex_auth = bin_dir.join(binary_name("codex-auth"));
    install_frontdoor_shims(
        &bin_dir,
        &installed_cdx,
        &installed_cdxr,
        &installed_codex_account,
        &installed_codex_auth,
    )?;

    if let Some(rc_file) = &target.profile {
        if let Some(parent) = rc_file.parent() {
            fs::create_dir_all(parent)?;
        }
        if !rc_file.exists() {
            fs::File::create(rc_file)?;
        }

        let block = render_shell_block(
            target.shell,
            &bin_dir,
            &installed_codex_account,
            &repo_root
                .join("target")
                .join("release")
                .join(binary_name("droid-account")),
        );
        update_rc_block(rc_file, &block)?;
    }

    println!(
        "Linked wrapper: {} -> {}",
        bin_dir.join(binary_name("cdx")).display(),
        cdx_bin.display()
    );
    println!(
        "Linked wrapper: {} -> {}",
        bin_dir.join(binary_name("cdxr")).display(),
        cdxr_bin.display()
    );
    println!(
        "Linked wrapper: {} -> {}",
        bin_dir.join(binary_name("codex-account")).display(),
        codex_account_bin.display()
    );
    println!(
        "Installed launcher: {}",
        bin_dir.join(frontdoor_launcher_name("cdx")).display()
    );
    println!(
        "Installed launcher: {}",
        bin_dir.join(frontdoor_launcher_name("cdxr")).display()
    );
    println!(
        "Linked wrapper: {} -> {}",
        bin_dir.join(binary_name("codex-auth")).display(),
        codex_auth_bin.display()
    );
    println!(
        "Linked wrapper: {} -> {}",
        bin_dir.join(binary_name("codex-session")).display(),
        codex_session_bin.display()
    );
    println!(
        "Linked wrapper: {} -> {}",
        bin_dir.join(binary_name("cdx-panel")).display(),
        cdx_panel_bin.display()
    );
    println!(
        "Linked wrapper: {} -> {}",
        bin_dir.join(binary_name("droid-account")).display(),
        droid_account_bin.display()
    );
    if let Some(rc_file) = &target.profile {
        println!("Updated shell rc: {}", rc_file.display());
    } else {
        println!("Skipped shell profile update (--no-profile)");
    }
    Ok(())
}

fn uninstall(env: &Env, args: &InstallArgs) -> Result<()> {
    let target = resolve_install_target(env, args)?;
    let bin_dir = target.bin_dir;
    for name in [
        "cdx",
        "cdxr",
        "codex-account",
        "codex-auth",
        "codex-session",
        "cdx-panel",
        "droid-account",
    ] {
        remove_path_if_exists(&bin_dir.join(binary_name(name)))?;
    }
    for launcher in frontdoor_launcher_paths(&bin_dir) {
        remove_path_if_exists(&launcher)?;
    }
    if let Some(rc_file) = target.profile
        && rc_file.exists()
    {
        remove_rc_block(&rc_file)?;
        println!("Updated shell rc: {}", rc_file.display());
    }
    Ok(())
}

fn resolve_install_target(env: &Env, args: &InstallArgs) -> Result<InstallTarget> {
    let shell = match args.shell.as_deref() {
        Some(value) => ShellKind::parse(value)?,
        None => detect_shell_kind()?,
    };
    let bin_dir = args
        .bin_dir
        .clone()
        .unwrap_or_else(|| detect_bin_dir(&env.base_home));
    let profile = if args.no_profile {
        None
    } else {
        args.profile.clone()
    };
    Ok(InstallTarget {
        shell,
        bin_dir,
        profile,
    })
}

fn install_frontdoor_shims(
    bin_dir: &Path,
    cdx_bin: &Path,
    cdxr_bin: &Path,
    codex_account_bin: &Path,
    codex_auth_bin: &Path,
) -> Result<()> {
    #[cfg(windows)]
    {
        for name in all_frontdoor_shim_names() {
            write_text_file(
                &bin_dir.join(format!("{name}.cmd")),
                &render_cmd_launcher(name, cdx_bin, cdxr_bin, codex_account_bin, codex_auth_bin),
            )?;
            write_text_file(
                &bin_dir.join(format!("{name}.ps1")),
                &render_powershell_launcher(
                    name,
                    cdx_bin,
                    cdxr_bin,
                    codex_account_bin,
                    codex_auth_bin,
                ),
            )?;
        }
    }

    #[cfg(not(windows))]
    {
        for name in all_frontdoor_shim_names() {
            write_text_file(
                &bin_dir.join(name),
                &render_posix_launcher(name, cdx_bin, cdxr_bin, codex_account_bin, codex_auth_bin),
            )?;
        }
    }

    Ok(())
}

fn render_posix_launcher(
    name: &str,
    cdx_bin: &Path,
    cdxr_bin: &Path,
    codex_account_bin: &Path,
    codex_auth_bin: &Path,
) -> String {
    let cdx = shell_double_quote(cdx_bin);
    let cdxr = shell_double_quote(cdxr_bin);
    let codex_account = shell_double_quote(codex_account_bin);
    match name {
        "cdx" => format!(
            "#!/usr/bin/env sh\nset -eu\nCDX_BIN=${{CDX_BIN:-{cdx}}}\nexec \"$CDX_BIN\" \"$@\"\n"
        ),
        "cdxr" | "cdxresume" => format!(
            "#!/usr/bin/env sh\nset -eu\nCDXR_BIN=${{CDXR_BIN:-{cdxr}}}\nexec \"$CDXR_BIN\" \"$@\"\n"
        ),
        "cdxp" => format!(
            "#!/usr/bin/env sh\nset -eu\nCODEX_ACCOUNT_BIN=${{CODEX_ACCOUNT_BIN:-{codex_account}}}\nif [ \"$#\" -eq 0 ]; then\n  exec \"$CODEX_ACCOUNT_BIN\" pick resume\nfi\naccount=\"$1\"\nshift\nexec \"$CODEX_ACCOUNT_BIN\" \"$account\" resume \"$@\"\n"
        ),
        _ => {
            let spec = simple_frontdoor_shim(name)
                .unwrap_or_else(|| panic!("unsupported launcher {name}"));
            render_simple_posix_launcher(
                spec,
                frontdoor_binary_path(spec.binary, codex_account_bin, codex_auth_bin),
            )
        }
    }
}

#[cfg(any(test, windows))]
fn render_cmd_launcher(
    name: &str,
    cdx_bin: &Path,
    cdxr_bin: &Path,
    codex_account_bin: &Path,
    codex_auth_bin: &Path,
) -> String {
    let cdx = cdx_bin.display();
    let cdxr = cdxr_bin.display();
    let codex_account = codex_account_bin.display();
    match name {
        "cdx" => format!(
            "@echo off\r\nsetlocal\r\nif defined CDX_BIN (\r\n  set \"CDX_BIN=%CDX_BIN%\"\r\n) else (\r\n  set \"CDX_BIN={cdx}\"\r\n)\r\n\"%CDX_BIN%\" %*\r\n"
        ),
        "cdxr" | "cdxresume" => format!(
            "@echo off\r\nsetlocal\r\nif defined CDXR_BIN (\r\n  set \"CDXR_BIN=%CDXR_BIN%\"\r\n) else (\r\n  set \"CDXR_BIN={cdxr}\"\r\n)\r\n\"%CDXR_BIN%\" %*\r\n"
        ),
        "cdxp" => format!(
            "@echo off\r\nsetlocal\r\nif defined CODEX_ACCOUNT_BIN (\r\n  set \"CODEX_ACCOUNT_BIN=%CODEX_ACCOUNT_BIN%\"\r\n) else (\r\n  set \"CODEX_ACCOUNT_BIN={codex_account}\"\r\n)\r\nif \"%~1\"==\"\" (\r\n  \"%CODEX_ACCOUNT_BIN%\" pick resume\r\n  exit /b %errorlevel%\r\n)\r\nset \"account=%~1\"\r\nshift\r\n\"%CODEX_ACCOUNT_BIN%\" \"%account%\" resume %*\r\n"
        ),
        _ => {
            let spec = simple_frontdoor_shim(name)
                .unwrap_or_else(|| panic!("unsupported launcher {name}"));
            render_simple_cmd_launcher(
                spec,
                frontdoor_binary_path(spec.binary, codex_account_bin, codex_auth_bin),
            )
        }
    }
}

#[cfg(any(test, windows))]
fn render_powershell_launcher(
    name: &str,
    cdx_bin: &Path,
    cdxr_bin: &Path,
    codex_account_bin: &Path,
    codex_auth_bin: &Path,
) -> String {
    let cdx = powershell_quote(cdx_bin);
    let cdxr = powershell_quote(cdxr_bin);
    let codex_account = powershell_quote(codex_account_bin);
    match name {
        "cdx" => format!(
            "$ErrorActionPreference = 'Stop'\n$cdxBin = if ($env:CDX_BIN) {{ $env:CDX_BIN }} else {{ {cdx} }}\n& $cdxBin @Args\nexit $LASTEXITCODE\n"
        ),
        "cdxr" | "cdxresume" => format!(
            "$ErrorActionPreference = 'Stop'\n$cdxrBin = if ($env:CDXR_BIN) {{ $env:CDXR_BIN }} else {{ {cdxr} }}\n& $cdxrBin @Args\nexit $LASTEXITCODE\n"
        ),
        "cdxp" => format!(
            "$ErrorActionPreference = 'Stop'\n$codexAccountBin = if ($env:CODEX_ACCOUNT_BIN) {{ $env:CODEX_ACCOUNT_BIN }} else {{ {codex_account} }}\nif ($Args.Count -eq 0) {{\n  & $codexAccountBin pick resume\n  exit $LASTEXITCODE\n}}\n$account = $Args[0]\nif ($Args.Count -gt 1) {{\n  & $codexAccountBin $account resume @($Args[1..($Args.Count - 1)])\n}} else {{\n  & $codexAccountBin $account resume\n}}\nexit $LASTEXITCODE\n"
        ),
        _ => {
            let spec = simple_frontdoor_shim(name)
                .unwrap_or_else(|| panic!("unsupported launcher {name}"));
            render_simple_powershell_launcher(
                spec,
                frontdoor_binary_path(spec.binary, codex_account_bin, codex_auth_bin),
            )
        }
    }
}

fn all_frontdoor_shim_names() -> Vec<&'static str> {
    SPECIAL_FRONTDOOR_SHIMS
        .iter()
        .copied()
        .chain(SIMPLE_FRONTDOOR_SHIMS.iter().map(|shim| shim.name))
        .collect()
}

fn simple_frontdoor_shim(name: &str) -> Option<&'static SimpleFrontdoorShim> {
    SIMPLE_FRONTDOOR_SHIMS.iter().find(|shim| shim.name == name)
}

fn frontdoor_binary_path<'a>(
    binary: FrontdoorBinary,
    codex_account_bin: &'a Path,
    codex_auth_bin: &'a Path,
) -> &'a Path {
    match binary {
        FrontdoorBinary::CodexAccount => codex_account_bin,
        FrontdoorBinary::CodexAuth => codex_auth_bin,
    }
}

fn frontdoor_binary_env_var(binary: FrontdoorBinary) -> &'static str {
    match binary {
        FrontdoorBinary::CodexAccount => "CODEX_ACCOUNT_BIN",
        FrontdoorBinary::CodexAuth => "CODEX_AUTH_BIN",
    }
}

fn render_simple_posix_launcher(spec: &SimpleFrontdoorShim, binary_path: &Path) -> String {
    let env_var = frontdoor_binary_env_var(spec.binary);
    let default_bin = shell_double_quote(binary_path);
    let prefix = render_posix_static_args(spec.pre_args);
    format!(
        "#!/usr/bin/env sh\nset -eu\n{env_var}=${{{env_var}:-{default_bin}}}\nexec \"${env_var}\"{prefix} \"$@\"\n"
    )
}

#[cfg(any(test, windows))]
fn render_simple_cmd_launcher(spec: &SimpleFrontdoorShim, binary_path: &Path) -> String {
    let env_var = frontdoor_binary_env_var(spec.binary);
    let default_bin = binary_path.display();
    let prefix = render_cmd_static_args(spec.pre_args);
    format!(
        "@echo off\r\nsetlocal\r\nif defined {env_var} (\r\n  set \"{env_var}=%{env_var}%\"\r\n) else (\r\n  set \"{env_var}={default_bin}\"\r\n)\r\n\"%{env_var}%\"{prefix} %*\r\n"
    )
}

#[cfg(any(test, windows))]
fn render_simple_powershell_launcher(spec: &SimpleFrontdoorShim, binary_path: &Path) -> String {
    let env_var = frontdoor_binary_env_var(spec.binary);
    let default_bin = powershell_quote(binary_path);
    let binary_var = if matches!(spec.binary, FrontdoorBinary::CodexAccount) {
        "$codexAccountBin"
    } else {
        "$codexAuthBin"
    };
    let prefix = render_powershell_static_args(spec.pre_args);
    format!(
        "$ErrorActionPreference = 'Stop'\n{binary_var} = if ($env:{env_var}) {{ $env:{env_var} }} else {{ {default_bin} }}\n& {binary_var}{prefix} @Args\nexit $LASTEXITCODE\n"
    )
}

fn render_posix_static_args(args: &[&str]) -> String {
    args.iter()
        .map(|arg| format!(" \"{arg}\""))
        .collect::<String>()
}

#[cfg(any(test, windows))]
fn render_cmd_static_args(args: &[&str]) -> String {
    if args.is_empty() {
        String::new()
    } else {
        format!(" {}", args.join(" "))
    }
}

#[cfg(any(test, windows))]
fn render_powershell_static_args(args: &[&str]) -> String {
    if args.is_empty() {
        String::new()
    } else {
        format!(" {}", args.join(" "))
    }
}

fn write_text_file(path: &Path, contents: &str) -> Result<()> {
    fs::write(path, contents).with_context(|| format!("failed to write {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mut perms = fs::metadata(path)
            .with_context(|| format!("failed to stat {}", path.display()))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms)
            .with_context(|| format!("failed to chmod {}", path.display()))?;
    }
    Ok(())
}

fn frontdoor_launcher_paths(bin_dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for name in all_frontdoor_shim_names() {
        #[cfg(windows)]
        {
            paths.push(bin_dir.join(format!("{name}.cmd")));
            paths.push(bin_dir.join(format!("{name}.ps1")));
        }
        #[cfg(not(windows))]
        {
            paths.push(bin_dir.join(name));
        }
    }
    paths
}

fn frontdoor_launcher_name(name: &str) -> String {
    #[cfg(windows)]
    {
        match name {
            "cdx" => "cdx.cmd".to_string(),
            "cdxr" => "cdxr.cmd".to_string(),
            other => panic!("unsupported launcher {other}"),
        }
    }
    #[cfg(not(windows))]
    {
        name.to_string()
    }
}

fn fallback_to_legacy(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let legacy = legacy_wrapper_path()?
        .ok_or_else(|| anyhow!("legacy codex-account script not found for fallback"))?;
    let mut command = Command::new(legacy);
    command.args(args);
    command.env("REAL_HOME", &env.base_home);
    if let Some(real_codex) = resolve_real_codex_bin() {
        command.env("REAL_CODEX_BIN", real_codex);
    }
    if env::var_os("CODEX_QUOTA_TOOL").is_none()
        && let Some(path) = quota_tool()
    {
        command.env("CODEX_QUOTA_TOOL", path);
    }
    if env::var_os("CODEX_USAGE_CACHE_FILE").is_none()
        && let Some(path) = quota_cache_file()
    {
        command.env("CODEX_USAGE_CACHE_FILE", path);
    }
    if env::var_os("AI_USAGE_TOOL").is_none()
        && let Some(path) = usage_tool(false)
    {
        command.env("AI_USAGE_TOOL", path);
    }
    if env::var_os("AI_USAGE_LIVE_TOOL").is_none()
        && let Some(path) = usage_tool(true)
    {
        command.env("AI_USAGE_LIVE_TOOL", path);
    }
    let status = command.status()?;
    Ok(exit_code(status.code()))
}

fn current_binary() -> Result<PathBuf> {
    std::env::current_exe().context("failed to resolve current executable")
}

fn detect_repo_root() -> Result<Option<PathBuf>> {
    if let Ok(value) = env::var("CDX_REPO_DIR") {
        let path = PathBuf::from(value);
        if path.join("Cargo.toml").exists() {
            return Ok(Some(path));
        }
    }
    let exe = current_binary()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    if let Some(parent) = exe.parent()
        && parent
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name == "release" || name == "debug")
        && let Some(target_dir) = parent.parent()
        && target_dir.file_name().and_then(|name| name.to_str()) == Some("target")
        && let Some(repo_root) = target_dir.parent()
        && repo_root.join("Cargo.toml").exists()
    {
        return Ok(Some(repo_root.to_path_buf()));
    }
    let cwd = env::current_dir()?;
    if cwd.join("Cargo.toml").exists() {
        return Ok(Some(cwd));
    }
    Ok(None)
}

fn legacy_wrapper_path() -> Result<Option<PathBuf>> {
    let Some(repo_root) = detect_repo_root()? else {
        return Ok(None);
    };
    let path = repo_root.join("bin").join("codex-account");
    if path.exists() {
        Ok(Some(path))
    } else {
        Ok(None)
    }
}

fn find_rust_binary(_env: &Env, name: &str) -> Result<PathBuf> {
    if let Some(repo_root) = detect_repo_root()? {
        for candidate in [
            repo_root
                .join("target")
                .join("release")
                .join(binary_name(name)),
            repo_root
                .join("target")
                .join("debug")
                .join(binary_name(name)),
        ] {
            if candidate.exists() {
                return Ok(candidate);
            }
        }
    }
    which::which(name).with_context(|| format!("failed to locate {name}"))
}

fn build_release_binaries(repo_root: &Path) -> Result<()> {
    let manifest = repo_root.join("Cargo.toml");
    let cargo = which::which("cargo").context("cargo is required for codex-account install")?;
    let status = Command::new(cargo)
        .arg("build")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("--release")
        .arg("--bin")
        .arg("cdx")
        .arg("--bin")
        .arg("cdxr")
        .arg("--bin")
        .arg("codex-account")
        .arg("--bin")
        .arg("codex-auth")
        .arg("--bin")
        .arg("codex-session")
        .arg("--bin")
        .arg("cdx-panel")
        .arg("--bin")
        .arg("droid-account")
        .status()
        .context("failed to run cargo build for cdx-wrapper")?;
    if !status.success() {
        bail!("cargo build failed during codex-account install");
    }
    Ok(())
}

fn detect_bin_dir(base_home: &Path) -> PathBuf {
    env::var("CDX_WRAPPER_BIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| default_bin_dir(base_home))
}

fn default_bin_dir(base_home: &Path) -> PathBuf {
    if let Ok(local_app_data) = env::var("LOCALAPPDATA")
        && !local_app_data.trim().is_empty()
    {
        return PathBuf::from(local_app_data)
            .join("cdx-wrapper")
            .join("bin");
    }
    base_home.join(".local").join("bin")
}

fn detect_shell_kind() -> Result<ShellKind> {
    if let Ok(value) = env::var("CDX_WRAPPER_SHELL") {
        return ShellKind::parse(&value);
    }
    if let Ok(shell) = env::var("SHELL")
        && let Some(name) = Path::new(&shell).file_name().and_then(|name| name.to_str())
    {
        return ShellKind::parse(name);
    }
    Ok(ShellKind::Zsh)
}

fn render_shell_block(
    shell: ShellKind,
    bin_dir: &Path,
    codex_shell_bin: &Path,
    droid_shell_bin: &Path,
) -> String {
    match shell {
        ShellKind::Bash | ShellKind::Zsh => {
            let bin_dir = shell_single_quote(bin_dir);
            let codex = shell_single_quote(codex_shell_bin);
            let droid = shell_single_quote(droid_shell_bin);
            format!(
                "{SOURCE_BLOCK_START}\nexport PATH={bin_dir}:\"$PATH\"\neval \"$({codex} shell-init {})\"\neval \"$({droid} shell-init {})\"\n{SOURCE_BLOCK_END}\n",
                shell_name(shell),
                shell_name(shell),
            )
        }
        ShellKind::PowerShell => {
            let bin_dir = powershell_quote(bin_dir);
            let codex = powershell_quote(codex_shell_bin);
            let droid = powershell_quote(droid_shell_bin);
            format!(
                "{SOURCE_BLOCK_START}\n$env:PATH = {bin_dir} + \";\" + $env:PATH\nInvoke-Expression (& {codex} shell-init powershell | Out-String)\nInvoke-Expression (& {droid} shell-init powershell | Out-String)\n{SOURCE_BLOCK_END}\n"
            )
        }
    }
}

fn update_rc_block(path: &Path, block: &str) -> Result<()> {
    let existing = fs::read_to_string(path).unwrap_or_default();
    let updated = replace_or_append_block(&existing, block);
    fs::write(path, updated)?;
    Ok(())
}

fn remove_rc_block(path: &Path) -> Result<()> {
    let existing = fs::read_to_string(path).unwrap_or_default();
    let updated = remove_block(&existing);
    fs::write(path, updated)?;
    Ok(())
}

fn replace_or_append_block(existing: &str, block: &str) -> String {
    if let (Some(start), Some(end)) = (
        existing.find(SOURCE_BLOCK_START),
        existing.find(SOURCE_BLOCK_END),
    ) {
        let before = existing[..start].trim_end_matches('\n');
        let after = &existing[end + SOURCE_BLOCK_END.len()..];
        let after = after.trim_start_matches('\n');
        if before.is_empty() && after.is_empty() {
            return block.to_string();
        }
        if after.is_empty() {
            return format!("{before}\n\n{block}");
        }
        if before.is_empty() {
            return format!("{block}\n{after}");
        }
        return format!("{before}\n\n{block}\n{after}");
    }
    let trimmed = existing.trim_end_matches('\n');
    if trimmed.is_empty() {
        block.to_string()
    } else {
        format!("{trimmed}\n\n{block}")
    }
}

fn remove_block(existing: &str) -> String {
    if let (Some(start), Some(end)) = (
        existing.find(SOURCE_BLOCK_START),
        existing.find(SOURCE_BLOCK_END),
    ) {
        let before = existing[..start].trim_end_matches('\n');
        let after = &existing[end + SOURCE_BLOCK_END.len()..];
        let after = after.trim_start_matches('\n');
        match (before.is_empty(), after.is_empty()) {
            (true, true) => String::new(),
            (false, true) => format!("{before}\n"),
            (true, false) => format!("{after}\n"),
            (false, false) => format!("{before}\n\n{after}\n"),
        }
    } else {
        existing.to_string()
    }
}

#[cfg(unix)]
fn link_or_copy(src: &Path, dst: &Path) -> Result<()> {
    use std::os::unix::fs::symlink;

    remove_path_if_exists(dst)?;
    symlink(src, dst)
        .with_context(|| format!("failed to link {} -> {}", dst.display(), src.display()))?;
    Ok(())
}

#[cfg(not(unix))]
fn link_or_copy(src: &Path, dst: &Path) -> Result<()> {
    remove_path_if_exists(dst)?;
    fs::copy(src, dst)
        .with_context(|| format!("failed to copy {} -> {}", src.display(), dst.display()))?;
    Ok(())
}

fn remove_path_if_exists(path: &Path) -> Result<()> {
    if !path.exists() && path.symlink_metadata().is_err() {
        return Ok(());
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(unix)]
fn symlink_path(src: &Path, dst: &Path) -> Result<()> {
    use std::os::unix::fs::symlink;

    if dst.is_symlink() || dst.exists() {
        if dst.is_dir() && !dst.is_symlink() {
            fs::remove_dir_all(dst)?;
        } else {
            fs::remove_file(dst)?;
        }
    }
    symlink(src, dst)
        .with_context(|| format!("failed to symlink {} -> {}", dst.display(), src.display()))?;
    Ok(())
}

#[cfg(not(unix))]
fn symlink_path(src: &Path, dst: &Path) -> Result<()> {
    if dst.exists() {
        if dst.is_dir() {
            fs::remove_dir_all(dst)?;
        } else {
            fs::remove_file(dst)?;
        }
    }
    if src.is_dir() {
        fs::create_dir_all(dst)?;
    } else {
        fs::copy(src, dst)?;
    }
    Ok(())
}

fn shell_single_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r#"'\''"#))
}

fn shell_double_quote(path: &Path) -> String {
    format!(
        "\"{}\"",
        path.display()
            .to_string()
            .replace('\\', r#"\\"#)
            .replace('"', r#"\""#)
            .replace('$', r#"\$"#)
            .replace('`', r#"\`"#)
    )
}

fn powershell_quote(path: &Path) -> String {
    format!("\"{}\"", path.display().to_string().replace('"', "`\""))
}

fn shell_name(shell: ShellKind) -> &'static str {
    match shell {
        ShellKind::Bash => "bash",
        ShellKind::Zsh => "zsh",
        ShellKind::PowerShell => "powershell",
    }
}

#[cfg(windows)]
fn binary_name(name: &str) -> String {
    format!("{name}.exe")
}

#[cfg(not(windows))]
fn binary_name(name: &str) -> String {
    name.to_string()
}

fn exit_code(code: Option<i32>) -> ExitCode {
    match code {
        Some(code) if (0..=255).contains(&code) => ExitCode::from(code as u8),
        Some(_) => ExitCode::from(1),
        None => ExitCode::from(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, OnceLock};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        static ENV_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        ENV_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn temp_test_dir(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time works")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("cdx-wrapper-{name}-{unique}"));
        fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    fn test_env(name: &str) -> Env {
        let base = temp_test_dir(name);
        let root = base.join(".codex-accounts");
        fs::create_dir_all(&root).expect("create account root");
        Env {
            base_home: base.clone(),
            root: root.clone(),
            global_codex_dir: base.join(".codex"),
            global_config_file: base.join(".codex").join("config.toml"),
            global_agents_file: base.join(".codex").join("AGENTS.md"),
            global_history_file: base.join(".codex").join("history.jsonl"),
            global_session_index_file: base.join(".codex").join("session_index.jsonl"),
            global_state_sqlite_file: base.join(".codex").join("state_5.sqlite"),
            global_sessions_dir: base.join(".codex").join("sessions"),
            global_log_dir: base.join(".codex").join("log"),
            global_shell_snapshots_dir: base.join(".codex").join("shell_snapshots"),
            global_sqlite_dir: base.join(".codex").join("sqlite"),
            global_cache_dir: base.join(".codex").join("cache"),
            global_tmp_dir: base.join(".codex").join("tmp"),
            active_account_file: root.join(".active_account"),
            legacy_last_account_file: root.join(".last_account"),
            touched_account_file: root.join(".touched_account"),
        }
    }

    fn canonicalize_for_assert(path: PathBuf) -> PathBuf {
        if let Ok(canonical) = path.canonicalize() {
            return canonical;
        }

        let mut existing_prefix = path.as_path();
        let mut suffix = Vec::new();
        while !existing_prefix.exists() {
            let Some(name) = existing_prefix.file_name() else {
                return path;
            };
            suffix.push(name.to_os_string());
            let Some(parent) = existing_prefix.parent() else {
                return path;
            };
            existing_prefix = parent;
        }

        let mut rebuilt = existing_prefix
            .canonicalize()
            .unwrap_or_else(|_| existing_prefix.to_path_buf());
        for segment in suffix.iter().rev() {
            rebuilt.push(segment);
        }
        rebuilt
    }

    fn write_test_account(env: &Env, account: &str, metadata: &Value) {
        let home = env.account_home(account);
        fs::create_dir_all(home.join(".codex")).expect("create codex dir");
        fs::write(home.join(".codex").join("auth.json"), "{\"tokens\":{}}").expect("write auth");
        fs::write(
            home.join(".codex-account.json"),
            format!(
                "{}\n",
                serde_json::to_string_pretty(metadata).expect("serialize metadata")
            ),
        )
        .expect("write metadata");
    }

    fn write_shared_auth(env: &Env, email: &str, plan: &str, account_id: &str) {
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(br#"{"alg":"none","typ":"JWT"}"#);
        let payload = serde_json::json!({
            "email": email,
            "https://api.openai.com/auth": {
                "chatgpt_plan_type": plan,
            }
        });
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&payload).expect("serialize payload"));
        let id_token = format!("{header}.{payload}.sig");
        let auth = serde_json::json!({
            "tokens": {
                "id_token": id_token,
                "account_id": account_id,
            }
        });
        fs::create_dir_all(&env.global_codex_dir).expect("create global codex dir");
        fs::write(
            env.global_codex_dir.join("auth.json"),
            format!(
                "{}\n",
                serde_json::to_string_pretty(&auth).expect("serialize auth")
            ),
        )
        .expect("write shared auth");
    }

    fn write_shared_auth_with_workspace(
        env: &Env,
        email: &str,
        plan: &str,
        account_id: &str,
        user_id: &str,
        workspace_id: &str,
        workspace_title: &str,
    ) {
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(br#"{"alg":"none","typ":"JWT"}"#);
        let payload = serde_json::json!({
            "email": email,
            "https://api.openai.com/auth": {
                "chatgpt_plan_type": plan,
                "chatgpt_account_id": account_id,
                "chatgpt_user_id": user_id,
                "organizations": [{
                    "id": workspace_id,
                    "is_default": true,
                    "title": workspace_title,
                }]
            }
        });
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&payload).expect("serialize payload"));
        let id_token = format!("{header}.{payload}.sig");
        let auth = serde_json::json!({
            "tokens": {
                "id_token": id_token,
                "account_id": account_id,
            }
        });
        fs::create_dir_all(&env.global_codex_dir).expect("create global codex dir");
        fs::write(
            env.global_codex_dir.join("auth.json"),
            format!(
                "{}\n",
                serde_json::to_string_pretty(&auth).expect("serialize auth")
            ),
        )
        .expect("write shared auth");
    }

    fn write_cliproxy_export(path: &Path, payload: &Value) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create export parent");
        }
        fs::write(
            path,
            format!(
                "{}\n",
                serde_json::to_string_pretty(payload).expect("serialize export")
            ),
        )
        .expect("write export");
    }

    fn write_cliproxy_usage_snapshot(path: &Path, payload: &Value) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create snapshot parent");
        }
        fs::write(
            path,
            format!(
                "{}\n",
                serde_json::to_string_pretty(payload).expect("serialize snapshot")
            ),
        )
        .expect("write snapshot");
    }

    #[test]
    fn reconcile_login_account_prefers_shared_auth_email_over_colliding_account_id() {
        let env = test_env("reconcile-login-account");
        write_test_account(
            &env,
            "auth-dot-openai-dot-com-dot-2ba3r-at-passfwd-dot-com--team--personal-org-eddu",
            &serde_json::json!({
                "email": "auth.openai.com.2ba3r@passfwd.com",
                "lane_key": "team",
                "workspace_key": "org:org-eddu",
                "workspace_title": "Personal",
            }),
        );
        write_test_account(
            &env,
            "chat-dot-z-dot-ai-dot-opbce-at-southernwind-dot-xyz--team--personal-org-luDM",
            &serde_json::json!({
                "email": "chat.z.ai.opbce@southernwind.xyz",
                "lane_key": "team",
                "account_id": "3da8329e-2b25-4aee-9564-4e94250ed398",
                "identity_key": "user:user-BXhXl1DjvXX4u2Z6qglkyMij",
                "imported_from": "cli-proxy-plus",
                "auth_source": "cliproxy_import",
                "workspace_key": "org:org-luDM",
                "workspace_title": "Personal",
            }),
        );
        write_shared_auth(
            &env,
            "auth.openai.com.2ba3r@passfwd.com",
            "business",
            "3da8329e-2b25-4aee-9564-4e94250ed398",
        );

        let chosen = reconcile_login_account(&env).expect("reconcile");

        assert_eq!(
            chosen.as_deref(),
            Some("auth-dot-openai-dot-com-dot-2ba3r-at-passfwd-dot-com--team--personal-org-eddu")
        );
        assert_eq!(
            active_account(&env).as_deref(),
            Some("auth-dot-openai-dot-com-dot-2ba3r-at-passfwd-dot-com--team--personal-org-eddu")
        );
        assert_eq!(
            touched_account(&env).as_deref(),
            Some("auth-dot-openai-dot-com-dot-2ba3r-at-passfwd-dot-com--team--personal-org-eddu")
        );
    }

    #[test]
    fn reconcile_login_account_prefers_matching_workspace_for_same_email_and_lane() {
        let env = test_env("reconcile-login-account-workspace");
        write_test_account(
            &env,
            "demo--team--org-alpha",
            &serde_json::json!({
                "email": "multi@example.com",
                "lane_key": "team",
                "identity_key": "user:user-multi",
                "workspace_key": "org:org-alpha",
                "workspace_title": "Alpha",
                "auth_source": "fresh_login",
            }),
        );
        write_test_account(
            &env,
            "demo--team--org-beta",
            &serde_json::json!({
                "email": "multi@example.com",
                "lane_key": "team",
                "identity_key": "user:user-multi",
                "workspace_key": "org:org-beta",
                "workspace_title": "Beta",
                "auth_source": "fresh_login",
            }),
        );
        write_shared_auth_with_workspace(
            &env,
            "multi@example.com",
            "team",
            "acct-multi",
            "user-multi",
            "org-beta",
            "Beta",
        );

        let chosen = reconcile_login_account(&env).expect("reconcile");

        assert_eq!(chosen.as_deref(), Some("demo--team--org-beta"));
        assert_eq!(
            active_account(&env).as_deref(),
            Some("demo--team--org-beta")
        );
        assert_eq!(
            touched_account(&env).as_deref(),
            Some("demo--team--org-beta")
        );
    }

    #[test]
    fn reconcile_login_account_does_not_snap_free_login_to_paid_lane() {
        let env = test_env("reconcile-login-account-free");
        write_test_account(
            &env,
            "demo--plus",
            &serde_json::json!({
                "email": "demo@example.com",
                "lane_key": "plus",
                "identity_key": "user:user-demo",
                "workspace_key": "org:org-demo",
                "workspace_title": "Demo",
                "auth_source": "fresh_login",
            }),
        );
        write_shared_auth_with_workspace(
            &env,
            "demo@example.com",
            "free",
            "acct-demo",
            "user-demo",
            "org-demo",
            "Demo",
        );

        let chosen = reconcile_login_account(&env).expect("reconcile");

        assert_eq!(chosen, None);
        assert_eq!(active_account(&env), None);
        assert_eq!(touched_account(&env), None);
    }

    fn fake_jwt(claims: &Value) -> String {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(claims).expect("serialize claims"));
        format!("header.{payload}.sig")
    }

    fn read_metadata_value(value: &Value) -> Metadata {
        let dir = temp_test_dir("metadata-value");
        let path = dir.join(".codex-account.json");
        fs::write(
            &path,
            format!(
                "{}\n",
                serde_json::to_string_pretty(value).expect("serialize metadata value")
            ),
        )
        .expect("write metadata value");
        read_metadata(&path)
    }

    fn test_account_record(account: &str) -> AccountRecord {
        AccountRecord {
            account: account.to_string(),
            label: account.to_string(),
            email: String::new(),
            auth_source: String::new(),
            identity_key: String::new(),
            workspace_key: String::new(),
            workspace_title: String::new(),
            proven_lane: false,
            note: String::new(),
            favorite: false,
            active: false,
            touched: false,
            sessions: 0,
            last_session: String::new(),
            sessions_are_shared: true,
            last_known_plan_type: String::new(),
            free_plan_since: String::new(),
            route_blocked_reason: String::new(),
            quota_state: String::new(),
            quota_5h: String::new(),
            quota_7d: String::new(),
            quota_5h_reset: String::new(),
            quota_7d_reset: String::new(),
            app_server_live_sockets: 0,
            app_server_listeners: 0,
            app_server_managed_instances: 0,
            app_server_stdio_instances: 0,
            app_server_ws_instances: 0,
            app_server_unmanaged_total: 0,
            app_server_summary: String::new(),
            recent_hot_activity: 0,
            recent_warm_activity: 0,
            recent_activity_summary: String::new(),
            active_hot_sessions: 0,
            active_warm_sessions: 0,
            pinned_sessions: 0,
            session_pressure_summary: String::new(),
            live_codex_processes: 0,
            process_pressure_summary: String::new(),
            combined_pressure_score: 0,
            combined_pressure_summary: String::new(),
            routing_learned_score: 0,
            routing_launch_count: 0,
            routing_success_count: 0,
            routing_failure_count: 0,
            routing_last_selected_at: String::new(),
            routing_last_success_at: String::new(),
            routing_last_failure_at: String::new(),
            routing_live_pressure_score: 0,
            routing_score_summary: String::new(),
        }
    }

    #[test]
    fn usage_summary_from_rows_counts_live_states() {
        let mut ok = test_account_record("ok");
        ok.quota_state = "OK".to_string();
        ok.active = true;
        ok.live_codex_processes = 1;

        let mut stop = test_account_record("stop");
        stop.quota_state = "STOP".to_string();
        stop.touched = true;

        let mut blocked = test_account_record("blocked");
        blocked.quota_state = "ERR".to_string();
        blocked.route_blocked_reason = "free_plan".to_string();
        blocked.live_codex_processes = 2;

        let summary = usage_summary_from_rows(&[ok, stop, blocked]);

        assert_eq!(
            summary,
            UsageSummary {
                total: 3,
                usable: 1,
                stopped: 1,
                blocked: 1,
                active: 1,
                touched: 1,
                live_processes: 3,
            }
        );
    }

    #[test]
    fn render_usage_summary_text_marks_live_local_source() {
        let mut row = test_account_record("demo");
        row.last_known_plan_type = "team".to_string();
        row.quota_state = "OK".to_string();
        row.quota_5h = "100%".to_string();
        row.quota_7d = "84%".to_string();

        let rendered = render_usage_summary_text(&[row]);

        assert!(rendered.contains("CODX · live local/app-server"));
        assert!(rendered.contains("usable 1/1"));
        assert!(rendered.contains("demo | team | OK | 100% | 84%"));
    }

    #[test]
    fn mark_account_fresh_login_clears_import_lineage() {
        let _guard = env_lock();
        let env = test_env("fresh-login-clears-import-lineage");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "auth_source": "cliproxy_import",
                "imported_from": "cli-proxy-plus",
                "imported_at": "2026-04-08T00:00:00Z",
                "import_source": "cliproxy",
                "import_source_path": "/tmp/proxy.json",
                "source_account": "proxy-demo"
            }),
        );

        mark_account_fresh_login(&env, "demo").expect("mark fresh login");
        let value: Value = serde_json::from_str(
            &fs::read_to_string(env.metadata_file("demo")).expect("read metadata"),
        )
        .expect("parse metadata");

        assert_eq!(
            value.get("auth_source").and_then(Value::as_str),
            Some("fresh_login")
        );
        assert_eq!(value.get("imported_from"), None);
        assert_eq!(value.get("imported_at"), None);
        assert_eq!(value.get("import_source"), None);
        assert_eq!(value.get("import_source_path"), None);
        assert_eq!(value.get("source_account"), None);
        assert!(
            !value
                .get("last_login_machine")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .is_empty()
        );
        assert!(
            !value
                .get("last_login_at")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .is_empty()
        );
    }

    #[test]
    fn scrub_provider_env_removes_host_openai_overrides() {
        let _guard = env_lock();
        let mut command = Command::new("true");
        scrub_provider_env(&mut command);
        let envs = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().to_string(),
                    value.map(|value| value.to_os_string()),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();

        for key in SCRUBBED_PROVIDER_ENV_VARS {
            assert!(
                matches!(envs.get(*key), None | Some(None)),
                "expected {key} to be removed"
            );
        }
    }

    #[test]
    fn scrub_provider_env_can_be_disabled_explicitly() {
        let _guard = env_lock();
        unsafe {
            std::env::set_var(PRESERVE_PROVIDER_ENV_FLAG, "1");
        }
        let mut command = Command::new("true");
        scrub_provider_env(&mut command);
        let envs = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().to_string(),
                    value.map(|value| value.to_os_string()),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();

        for key in SCRUBBED_PROVIDER_ENV_VARS {
            assert!(
                !envs.contains_key(*key),
                "expected {key} to be preserved when {PRESERVE_PROVIDER_ENV_FLAG}=1"
            );
        }

        unsafe {
            std::env::remove_var(PRESERVE_PROVIDER_ENV_FLAG);
        }
    }

    #[test]
    fn resolve_account_requires_lane_suffix_for_ambiguous_label() {
        let env = test_env("resolve-account-lanes");
        write_test_account(
            &env,
            "demo-plus",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus"
            }),
        );
        write_test_account(
            &env,
            "demo-team",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );

        let err = resolve_account(&env, "demo").expect_err("ambiguous label should fail");
        assert!(
            err.to_string().contains("demo [plus]"),
            "unexpected error: {err:#}"
        );
        assert!(resolve_account(&env, "demo [team]").is_ok());
    }

    #[test]
    fn display_name_adds_lane_suffix_only_for_multi_lane_identity() {
        let env = test_env("display-name-lanes");
        write_test_account(
            &env,
            "demo-plus",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus"
            }),
        );
        write_test_account(
            &env,
            "demo-team",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );
        write_test_account(
            &env,
            "solo-plus",
            &json!({
                "label": "solo",
                "email": "solo@example.com",
                "identity_key": "account:solo",
                "lane_key": "plus"
            }),
        );

        assert_eq!(
            display_name(&env, "demo-plus").expect("display"),
            "demo [plus]"
        );
        assert_eq!(
            display_name(&env, "demo-team").expect("display"),
            "demo [team]"
        );
        assert_eq!(display_name(&env, "solo-plus").expect("display"), "solo");
    }

    #[test]
    fn metadata_lane_key_prefers_confirmed_entitlement_over_unknown_lane() {
        let meta = read_metadata_value(&json!({
            "label": "pweter",
            "email": "pweter@example.com",
            "identity_key": "email:pweter@example.com",
            "lane_key": "unknown",
            "entitlements": [
                {
                    "entitlement_key": "team",
                    "lane_key": "team",
                    "lane_last_confirmed_at": "2026-04-04T09:50:32Z",
                    "last_known_plan_type": "team"
                }
            ]
        }));

        assert_eq!(metadata_lane_key(&meta), "team");
    }

    #[test]
    fn resolved_account_metas_collapse_same_lane_duplicates_but_keep_real_lanes() {
        let env = test_env("visible-account-dedupe");
        write_test_account(
            &env,
            "pweter",
            &json!({
                "label": "pweter",
                "email": "pweter@example.com",
                "identity_key": "email:pweter@example.com",
                "lane_key": "plus",
                "lane_last_confirmed_at": "2026-04-04T09:45:42Z",
                "last_known_plan_type": "plus"
            }),
        );
        write_test_account(
            &env,
            "pweter--plus",
            &json!({
                "label": "pweter",
                "email": "pweter@example.com",
                "identity_key": "email:pweter@example.com",
                "lane_key": "plus",
                "lane_last_confirmed_at": "2026-04-04T09:45:44Z",
                "last_known_plan_type": "plus"
            }),
        );
        write_test_account(
            &env,
            "pweter--team",
            &json!({
                "label": "pweter",
                "email": "pweter@example.com",
                "identity_key": "email:pweter@example.com",
                "lane_key": "unknown",
                "lane_last_confirmed_at": "2026-04-03T14:50:56Z",
                "entitlements": [
                    {
                        "entitlement_key": "team",
                        "lane_key": "team",
                        "lane_last_confirmed_at": "2026-04-04T09:50:32Z",
                        "last_known_plan_type": "team"
                    }
                ]
            }),
        );
        write_test_account(
            &env,
            "pweter--team-2",
            &json!({
                "label": "pweter",
                "email": "pweter@example.com",
                "identity_key": "email:pweter@example.com",
                "lane_key": "team",
                "lane_last_confirmed_at": "2026-04-04T09:50:32Z",
                "last_known_plan_type": "team"
            }),
        );

        let visible = resolved_account_metas(&env).expect("visible account metas");
        let labels = visible
            .iter()
            .map(|row| rendered_display_name(&row.account, &row.metadata, &visible))
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            vec!["pweter [plus]".to_string(), "pweter [team]".to_string()]
        );
        assert_eq!(
            resolve_account(&env, "pweter [team]").expect("resolve team lane"),
            "pweter--team-2"
        );

        let records = account_records(&env).expect("account records");
        let visible_accounts = records
            .iter()
            .map(|row| row.account.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            visible_accounts,
            vec!["pweter".to_string(), "pweter--team-2".to_string()]
        );
    }

    #[test]
    fn resolved_account_metas_prefer_fresh_plus_root_over_imported_sibling() {
        let env = test_env("visible-account-prefers-fresh-plus");
        write_test_account(
            &env,
            "vikione88-at-gmail-dot-com",
            &json!({
                "label": "vikione88@gmail.com",
                "email": "vikione88@gmail.com",
                "auth_source": "cliproxy_import",
                "imported_from": "cli-proxy-plus",
                "identity_key": "user:user-Z3ZY",
                "workspace_key": "org:org-HliE",
                "workspace_title": "Personal",
                "lane_key": "plus",
                "last_known_plan_type": "plus",
                "last_plan_seen_at": "2026-04-08T10:00:00Z"
            }),
        );
        write_test_account(
            &env,
            "vikione88-at-gmail-dot-com-2",
            &json!({
                "label": "vikione",
                "email": "vikione88@gmail.com",
                "auth_source": "fresh_login",
                "identity_key": "email:vikione88@gmail.com",
                "lane_key": "plus",
                "last_known_plan_type": "plus",
                "last_plan_seen_at": "2026-04-08T09:00:00Z"
            }),
        );

        let visible = resolved_account_metas(&env).expect("visible account metas");
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].account, "vikione88-at-gmail-dot-com-2");
        assert_eq!(visible[0].metadata.identity_key, "user:user-Z3ZY");
        assert_eq!(visible[0].metadata.workspace_key, "org:org-HliE");
    }

    #[test]
    fn cached_quota_state_prefers_record_key_over_same_email_row() {
        let _guard = env_lock();
        let env = test_env("quota-record-key");
        write_test_account(
            &env,
            "demo-team",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );

        let cache_path = env.root.join("snapshot.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "email": "demo@example.com",
                        "identity_key": "account:demo",
                        "lane_key": "plus",
                        "record_key": "account:demo::plus",
                        "quota": {"plan_type": "plus", "allowed": true, "limit_reached": false},
                        "alerts": []
                    },
                    {
                        "email": "demo@example.com",
                        "identity_key": "account:demo",
                        "lane_key": "team",
                        "record_key": "account:demo::team",
                        "quota": {"plan_type": "team", "allowed": false, "limit_reached": true},
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");

        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
        }
        let state = account_cached_quota_state(&env, "demo-team").expect("state");
        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
        }
        assert_eq!(state.as_deref(), Some("STOP"));
    }

    #[test]
    fn read_metadata_bootstraps_entitlements_from_legacy_lane_fields() {
        let env = test_env("metadata-entitlements-bootstrap");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus",
                "lane_source": "app_server",
                "lane_last_confirmed_at": "2026-04-03T05:00:00Z",
                "last_known_plan_type": "plus"
            }),
        );

        let metadata = read_metadata(&env.metadata_file("demo"));
        assert_eq!(metadata.entitlements.len(), 1);
        assert_eq!(metadata.entitlements[0].entitlement_key, "plus");
        assert_eq!(metadata.entitlements[0].lane_key, "plus");
    }

    #[test]
    fn account_cached_quota_state_marks_unverified_rows_as_saved() {
        let _guard = env_lock();
        let env = test_env("account-cached-state-saved");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );

        let cache_path = env.base_home.join("codex-usage.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "source_account": "demo",
                        "email": "demo@example.com",
                        "identity_key": "account:demo",
                        "lane_key": "team",
                        "record_key": "account:demo::team",
                        "quota": {
                            "plan_type": "team"
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");

        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
        }
        let state = account_cached_quota_state(&env, "demo").expect("state");
        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
        }
        assert_eq!(state.as_deref(), Some("SAVED"));
    }

    #[test]
    fn update_metadata_from_probe_preserves_existing_other_entitlements() {
        let env = test_env("metadata-entitlements-preserve");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus",
                "lane_source": "app_server",
                "lane_last_confirmed_at": "2026-04-03T05:00:00Z",
                "last_known_plan_type": "plus",
                "entitlements": [
                    {
                        "entitlement_key": "plus",
                        "lane_key": "plus",
                        "lane_source": "app_server",
                        "lane_last_confirmed_at": "2026-04-03T05:00:00Z",
                        "last_known_plan_type": "plus"
                    },
                    {
                        "entitlement_key": "team",
                        "lane_key": "team",
                        "lane_source": "manual_seed",
                        "lane_last_confirmed_at": "2026-04-02T05:00:00Z",
                        "last_known_plan_type": "team"
                    }
                ]
            }),
        );

        let existing = read_metadata(&env.metadata_file("demo"));
        let probe = AppServerProbeRecord {
            fetched_at: "2026-04-03T06:00:00Z".to_string(),
            account: Some(AppServerAccountSnapshot {
                email: Some("demo@example.com".to_string()),
                plan_type: Some("plus".to_string()),
                ..AppServerAccountSnapshot::default()
            }),
            ..AppServerProbeRecord::default()
        };

        update_metadata_from_probe(&env, "demo", &existing, &probe).expect("probe update");
        let updated = read_metadata(&env.metadata_file("demo"));
        let lanes = updated
            .entitlements
            .iter()
            .map(|entitlement| entitlement.lane_key.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert!(lanes.contains("plus"));
        assert!(lanes.contains("team"));
        assert_eq!(updated.lane_key, "plus");
    }

    #[test]
    fn smart_resume_active_account_requires_known_usable_state() {
        let _guard = env_lock();
        let env = test_env("smart-resume-active-gate");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus"
            }),
        );

        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
        }
        assert!(
            !should_use_active_account_for_smart_resume(&env, "demo")
                .expect("no cache should fall back")
        );

        let cache_path = env.root.join("snapshot.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "email": "demo@example.com",
                        "identity_key": "account:demo",
                        "lane_key": "plus",
                        "record_key": "account:demo::plus",
                        "quota": {"plan_type": "plus", "allowed": false, "limit_reached": true},
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");
        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
            std::env::set_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS", "9999");
        }
        assert!(
            !should_use_active_account_for_smart_resume(&env, "demo")
                .expect("fresh STOP should block")
        );

        std::thread::sleep(std::time::Duration::from_secs(1));
        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS", "0");
        }
        assert!(
            !should_use_active_account_for_smart_resume(&env, "demo")
                .expect("stale STOP should still block")
        );
        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS");
        }
    }

    #[test]
    fn smart_resume_active_account_prefers_live_probe_over_stale_cached_stop() {
        let _guard = env_lock();
        let env = test_env("smart-resume-active-live-probe-wins");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );

        let cache_path = env.root.join("snapshot.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "email": "demo@example.com",
                        "identity_key": "account:demo",
                        "lane_key": "team",
                        "record_key": "account:demo::team",
                        "quota": {
                            "plan_type": "team",
                            "allowed": false,
                            "limit_reached": true,
                            "primary_window": {"remaining_percent": 100},
                            "secondary_window": {"remaining_percent": 0}
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");
        write_probe(
            &probe_path(&env.base_home, "demo"),
            &AppServerProbeRecord {
                fetched_at: now_rfc3339(),
                account_id: "demo".to_string(),
                account: Some(AppServerAccountSnapshot {
                    email: Some("demo@example.com".to_string()),
                    plan_type: Some("team".to_string()),
                    ..AppServerAccountSnapshot::default()
                }),
                rate_limits: Some(AppServerRateLimitSnapshot {
                    plan_type: Some("team".to_string()),
                    primary: Some(AppServerRateWindow {
                        remaining_percent: Some(100),
                        resets_at: Some("2026-04-14T23:00:00Z".to_string()),
                        ..AppServerRateWindow::default()
                    }),
                    secondary: Some(AppServerRateWindow {
                        remaining_percent: Some(84),
                        resets_at: Some("2026-04-20T23:00:00Z".to_string()),
                        ..AppServerRateWindow::default()
                    }),
                    ..AppServerRateLimitSnapshot::default()
                }),
                ..AppServerProbeRecord::default()
            },
        )
        .expect("write live probe");

        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
            std::env::set_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS", "9999");
        }
        assert!(
            should_use_active_account_for_smart_resume(&env, "demo")
                .expect("live probe should override stale cached STOP")
        );
        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS");
        }
    }

    #[test]
    fn best_account_for_smart_resume_prefers_ok_then_headroom_then_favorite() {
        let _guard = env_lock();
        let env = test_env("smart-resume-best-account");
        write_test_account(
            &env,
            "best",
            &json!({
                "label": "best",
                "email": "best@example.com",
                "identity_key": "account:best",
                "lane_key": "plus",
                "favorite": true
            }),
        );
        write_test_account(
            &env,
            "warny",
            &json!({
                "label": "warny",
                "email": "warny@example.com",
                "identity_key": "account:warny",
                "lane_key": "plus"
            }),
        );
        write_test_account(
            &env,
            "stopped",
            &json!({
                "label": "stopped",
                "email": "stopped@example.com",
                "identity_key": "account:stopped",
                "lane_key": "plus"
            }),
        );

        let cache_path = env.root.join("snapshot.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "email": "best@example.com",
                        "identity_key": "account:best",
                        "lane_key": "plus",
                        "record_key": "account:best::plus",
                        "quota": {
                            "plan_type": "plus",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 91},
                            "secondary_window": {"remaining_percent": 60}
                        },
                        "alerts": []
                    },
                    {
                        "email": "warny@example.com",
                        "identity_key": "account:warny",
                        "lane_key": "plus",
                        "record_key": "account:warny::plus",
                        "quota": {
                            "plan_type": "plus",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 12},
                            "secondary_window": {"remaining_percent": 90}
                        },
                        "alerts": ["low-primary"]
                    },
                    {
                        "email": "stopped@example.com",
                        "identity_key": "account:stopped",
                        "lane_key": "plus",
                        "record_key": "account:stopped::plus",
                        "quota": {
                            "plan_type": "plus",
                            "allowed": false,
                            "limit_reached": true,
                            "primary_window": {"remaining_percent": 0},
                            "secondary_window": {"remaining_percent": 0}
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");

        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
            std::env::set_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS", "9999");
        }
        assert_eq!(
            best_account_for_smart_resume(&env).expect("best account"),
            Some("best".to_string())
        );
        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS");
        }
    }

    #[test]
    fn best_account_for_smart_resume_prefers_higher_learned_score_when_otherwise_equal() {
        let _guard = env_lock();
        let env = test_env("smart-resume-learned-score");
        write_test_account(
            &env,
            "alpha",
            &json!({
                "label": "alpha",
                "email": "alpha@example.com",
                "identity_key": "account:alpha",
                "lane_key": "plus"
            }),
        );
        write_test_account(
            &env,
            "beta",
            &json!({
                "label": "beta",
                "email": "beta@example.com",
                "identity_key": "account:beta",
                "lane_key": "plus"
            }),
        );

        let cache_path = env.root.join("snapshot.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "source_account": "alpha",
                        "email": "alpha@example.com",
                        "identity_key": "account:alpha",
                        "lane_key": "plus",
                        "record_key": "account:alpha::plus",
                        "quota": {
                            "plan_type": "plus",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 80},
                            "secondary_window": {"remaining_percent": 80}
                        },
                        "alerts": []
                    },
                    {
                        "source_account": "beta",
                        "email": "beta@example.com",
                        "identity_key": "account:beta",
                        "lane_key": "plus",
                        "record_key": "account:beta::plus",
                        "quota": {
                            "plan_type": "plus",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 80},
                            "secondary_window": {"remaining_percent": 80}
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");
        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
            std::env::set_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS", "9999");
        }

        let memory = RoutingMemory {
            accounts: std::collections::BTreeMap::from([
                (
                    "alpha".to_string(),
                    RoutingAccountMemory {
                        trust_score_milli: 50,
                        ..RoutingAccountMemory::default()
                    },
                ),
                (
                    "beta".to_string(),
                    RoutingAccountMemory {
                        trust_score_milli: 420,
                        ..RoutingAccountMemory::default()
                    },
                ),
            ]),
        };
        save_routing_memory(&env, &memory).expect("save memory");

        assert_eq!(
            best_account_for_smart_resume(&env).expect("best account"),
            Some("beta".to_string())
        );

        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS");
        }
    }

    #[test]
    fn routing_memory_updates_scores_slowly() {
        let _guard = env_lock();
        let env = test_env("routing-memory-updates");

        update_routing_memory_for_exit_code(&env, "demo", Some(0)).expect("record success");
        let memory = load_routing_memory(&env);
        let after_success = memory.accounts.get("demo").expect("demo entry");
        assert_eq!(after_success.success_count, 1);
        assert_eq!(after_success.failure_count, 0);
        assert_eq!(after_success.trust_score_milli, 120);
        assert!(!after_success.last_success_at.is_empty());

        update_routing_memory_for_exit_code(&env, "demo", Some(1)).expect("record failure");
        let memory = load_routing_memory(&env);
        let after_failure = memory.accounts.get("demo").expect("demo entry");
        assert_eq!(after_failure.success_count, 1);
        assert_eq!(after_failure.failure_count, 1);
        assert_eq!(after_failure.trust_score_milli, -60);
        assert!(!after_failure.last_failure_at.is_empty());

        update_routing_memory_for_exit_code(&env, "demo", Some(130))
            .expect("ctrl-c should be ignored");
        let memory = load_routing_memory(&env);
        let after_interrupt = memory.accounts.get("demo").expect("demo entry");
        assert_eq!(after_interrupt.success_count, 1);
        assert_eq!(after_interrupt.failure_count, 1);
        assert_eq!(after_interrupt.trust_score_milli, -60);
    }

    #[test]
    fn touch_routing_memory_on_launch_records_statefully() {
        let _guard = env_lock();
        let env = test_env("routing-memory-touch");

        touch_routing_memory_on_launch(&env, "demo").expect("first touch");
        let memory = load_routing_memory(&env);
        let entry = memory.accounts.get("demo").expect("demo entry");
        assert_eq!(entry.launch_count, 1);
        assert!(!entry.last_selected_at.is_empty());

        touch_routing_memory_on_launch(&env, "demo").expect("second touch");
        let memory = load_routing_memory(&env);
        let entry = memory.accounts.get("demo").expect("demo entry");
        assert_eq!(entry.launch_count, 2);
    }

    #[test]
    fn best_account_for_smart_resume_prefers_lower_live_pressure_when_otherwise_equal() {
        let _guard = env_lock();
        let env = test_env("smart-resume-live-pressure");
        write_test_account(
            &env,
            "busy",
            &json!({
                "label": "busy",
                "email": "busy@example.com",
                "identity_key": "account:busy",
                "lane_key": "plus"
            }),
        );
        write_test_account(
            &env,
            "calm",
            &json!({
                "label": "calm",
                "email": "calm@example.com",
                "identity_key": "account:calm",
                "lane_key": "plus"
            }),
        );

        let cache_path = env.root.join("snapshot.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "source_account": "busy",
                        "email": "busy@example.com",
                        "identity_key": "account:busy",
                        "lane_key": "plus",
                        "record_key": "account:busy::plus",
                        "quota": {
                            "plan_type": "plus",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 80},
                            "secondary_window": {"remaining_percent": 80}
                        },
                        "alerts": []
                    },
                    {
                        "source_account": "calm",
                        "email": "calm@example.com",
                        "identity_key": "account:calm",
                        "lane_key": "plus",
                        "record_key": "account:calm::plus",
                        "quota": {
                            "plan_type": "plus",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 80},
                            "secondary_window": {"remaining_percent": 80}
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");
        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
            std::env::set_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS", "9999");
        }

        fs::create_dir_all(env.global_cache_dir.as_path()).expect("create cache dir");
        fs::write(
            env.global_cache_dir.join("cdx-v2-processes.json"),
            serde_json::to_string_pretty(&json!({
                "entries": [
                    {"account": "busy", "pid": std::process::id(), "started_at": Utc::now().timestamp()},
                    {"account": "busy", "pid": std::process::id(), "started_at": Utc::now().timestamp()}
                ]
            }))
            .expect("serialize process usage"),
        )
        .expect("write process usage");
        unsafe {
            std::env::set_var("CODEX_BASE_HOME", &env.base_home);
            std::env::set_var("CODEX_ACCOUNT_ROOT", &env.root);
            std::env::set_var("CLIPROXY_STATE_HOME", env.base_home.join("cli-proxy-plus"));
        }

        assert_eq!(
            best_account_for_smart_resume(&env).expect("best account"),
            Some("calm".to_string())
        );

        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS");
            std::env::remove_var("CODEX_BASE_HOME");
            std::env::remove_var("CODEX_ACCOUNT_ROOT");
            std::env::remove_var("CLIPROXY_STATE_HOME");
        }
    }

    #[test]
    fn find_cached_quota_row_falls_back_to_source_account_when_lane_changes() {
        let rows = vec![json!({
            "source_account": "demo",
            "email": "demo@example.com",
            "identity_key": "account:demo",
            "lane_key": "free",
            "record_key": "account:demo::free",
            "quota": {"plan_type": "free"}
        })];
        let meta = Metadata {
            email: "demo@example.com".to_string(),
            identity_key: "account:demo".to_string(),
            lane_key: "plus".to_string(),
            last_known_plan_type: "plus".to_string(),
            ..Metadata::default()
        };

        let (row, match_kind) = find_cached_quota_row(&rows, "demo", &meta).expect("matched row");
        assert_eq!(row.get("lane_key").and_then(Value::as_str), Some("free"));
        assert_eq!(match_kind, CachedQuotaMatchKind::SourceAccount);
    }

    #[test]
    fn find_cached_quota_row_matches_pinned_lane_root_by_email_and_lane() {
        let rows = vec![json!({
            "source_account": "demo",
            "email": "demo@example.com",
            "lane_key": "team",
            "quota": {"plan_type": "team"}
        })];
        let meta = Metadata {
            email: "demo@example.com".to_string(),
            lane_key: "team".to_string(),
            lane_source: "cliproxy_snapshot".to_string(),
            ..Metadata::default()
        };

        let (row, match_kind) =
            find_cached_quota_row(&rows, "demo--team", &meta).expect("matched row");
        assert_eq!(row.get("lane_key").and_then(Value::as_str), Some("team"));
        assert_eq!(match_kind, CachedQuotaMatchKind::EmailLane);
    }

    #[test]
    fn cached_quota_summary_updates_lane_fields_from_live_row() {
        let _guard = env_lock();
        let env = test_env("cached-quota-updates-lane-fields");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus",
                "last_known_plan_type": "plus",
                "last_known_plan_tier": "plus"
            }),
        );

        let cache_path = env.root.join("snapshot.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "source_account": "demo",
                        "email": "demo@example.com",
                        "identity_key": "account:demo",
                        "lane_key": "free",
                        "record_key": "account:demo::free",
                        "quota": {
                            "plan_type": "free",
                            "primary_window": {"remaining_percent": 100}
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");

        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
        }
        let summary = cached_quota_summary(&env, "demo")
            .expect("summary result")
            .expect("summary exists");
        assert_eq!(summary.state, "FREE");

        let updated = read_metadata(&env.metadata_file("demo"));
        assert_eq!(updated.last_known_plan_type, "free");
        assert_eq!(updated.last_known_plan_tier, "free");
        assert_eq!(updated.lane_key, "free");
        assert_eq!(updated.route_blocked_reason, "free_plan");
        assert!(
            updated
                .entitlements
                .iter()
                .any(|item| item.lane_key == "free")
        );

        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
        }
    }

    #[test]
    fn cached_quota_summary_does_not_override_newer_paid_app_server_metadata_with_free() {
        let _guard = env_lock();
        let env = test_env("cached-quota-preserve-paid-app-server");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team",
                "lane_source": "app_server",
                "lane_last_confirmed_at": "2026-04-11T21:41:44Z",
                "last_known_plan_type": "team",
                "last_known_plan_tier": "team",
                "last_plan_seen_at": "2026-04-11T21:41:44Z",
                "route_blocked_reason": "free_plan",
                "free_plan_since": "2026-04-10T19:55:45Z",
                "entitlements": [
                    {
                        "entitlement_key": "free",
                        "lane_key": "free",
                        "lane_source": "quota_cache",
                        "lane_last_confirmed_at": "2026-04-10T19:55:45Z",
                        "last_known_plan_type": "free"
                    },
                    {
                        "entitlement_key": "team",
                        "lane_key": "team",
                        "lane_source": "app_server",
                        "lane_last_confirmed_at": "2026-04-11T21:41:44Z",
                        "last_known_plan_type": "team",
                        "workspace_key": "org:org-demo",
                        "workspace_title": "Personal"
                    }
                ]
            }),
        );

        let cache_path = env.root.join("snapshot.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "source_account": "demo",
                        "email": "demo@example.com",
                        "identity_key": "account:demo",
                        "lane_key": "free",
                        "record_key": "account:demo::free",
                        "quota": {
                            "fetched_at": "2026-04-10T19:55:45Z",
                            "plan_type": "free",
                            "primary_window": {"remaining_percent": 100}
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");

        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
        }
        let summary = cached_quota_summary(&env, "demo")
            .expect("summary result")
            .expect("summary exists");
        assert_eq!(summary.state, "FREE");

        let updated = read_metadata(&env.metadata_file("demo"));
        assert_eq!(updated.last_known_plan_type, "team");
        assert_eq!(updated.last_known_plan_tier, "team");
        assert_eq!(updated.lane_key, "team");
        assert_eq!(updated.route_blocked_reason, "");
        assert_eq!(updated.free_plan_since, "");

        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
        }
    }

    #[test]
    fn cached_quota_summary_marks_email_only_live_rows_as_weak_cached() {
        let _guard = env_lock();
        let env = test_env("cached-quota-weak-match");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus"
            }),
        );

        let cache_path = env.root.join("snapshot.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "email": "demo@example.com",
                        "quota": {
                            "source": "app_server",
                            "fetched_at": "2026-04-04T10:00:00Z",
                            "plan_type": "plus",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 88},
                            "secondary_window": {"remaining_percent": 55}
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");

        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
        }
        let summary = cached_quota_summary(&env, "demo")
            .expect("summary result")
            .expect("summary exists");
        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
        }

        assert_eq!(summary.state, "OK");
        assert_eq!(summary.evidence_level, "weak_cached");
        assert_eq!(summary.verified_at.as_deref(), Some("2026-04-04T10:00:00Z"));
    }

    #[test]
    fn app_server_quota_summary_prefers_live_rate_limits() {
        let probe = AppServerProbeRecord {
            fetched_at: "2026-04-08T06:30:00Z".to_string(),
            account: Some(AppServerAccountSnapshot {
                email: Some("demo@example.com".to_string()),
                plan_type: Some("team".to_string()),
                ..AppServerAccountSnapshot::default()
            }),
            rate_limits: Some(AppServerRateLimitSnapshot {
                plan_type: Some("team".to_string()),
                primary: Some(AppServerRateWindow {
                    remaining_percent: Some(100),
                    resets_at: Some("2026-04-08T08:00:00Z".to_string()),
                    ..AppServerRateWindow::default()
                }),
                secondary: Some(AppServerRateWindow {
                    remaining_percent: Some(42),
                    resets_at: Some("2026-04-12T12:00:00Z".to_string()),
                    ..AppServerRateWindow::default()
                }),
                ..AppServerRateLimitSnapshot::default()
            }),
            ..AppServerProbeRecord::default()
        };

        let summary = app_server_quota_summary_from_probe(&probe).expect("summary exists");
        assert_eq!(summary.state, "OK");
        assert_eq!(summary.five_remaining, 100);
        assert_eq!(summary.seven_remaining, 42);
        assert_eq!(summary.evidence_level, "app_server_live");
        assert_eq!(summary.verified_at.as_deref(), Some("2026-04-08T06:30:00Z"));
        assert_eq!(
            summary.five_reset_at.as_deref(),
            Some("2026-04-08T08:00:00Z")
        );
        assert_eq!(
            summary.seven_reset_at.as_deref(),
            Some("2026-04-12T12:00:00Z")
        );
    }

    #[test]
    fn app_server_quota_summary_marks_exhausted_limits_as_stop() {
        let probe = AppServerProbeRecord {
            fetched_at: "2026-04-08T06:30:00Z".to_string(),
            rate_limits: Some(AppServerRateLimitSnapshot {
                plan_type: Some("business".to_string()),
                primary: Some(AppServerRateWindow {
                    remaining_percent: Some(0),
                    ..AppServerRateWindow::default()
                }),
                secondary: Some(AppServerRateWindow {
                    remaining_percent: Some(26),
                    ..AppServerRateWindow::default()
                }),
                ..AppServerRateLimitSnapshot::default()
            }),
            ..AppServerProbeRecord::default()
        };

        let summary = app_server_quota_summary_from_probe(&probe).expect("summary exists");
        assert_eq!(summary.state, "STOP");
        assert_eq!(summary.five_remaining, 0);
        assert_eq!(summary.seven_remaining, 26);
    }

    #[test]
    fn app_server_quota_summary_prefers_best_rate_limit_from_map() {
        let mut by_limit = std::collections::BTreeMap::new();
        by_limit.insert(
            "free".to_string(),
            AppServerRateLimitSnapshot {
                plan_type: Some("free".to_string()),
                primary: Some(AppServerRateWindow {
                    remaining_percent: Some(0),
                    ..AppServerRateWindow::default()
                }),
                ..AppServerRateLimitSnapshot::default()
            },
        );
        by_limit.insert(
            "team".to_string(),
            AppServerRateLimitSnapshot {
                plan_type: Some("team".to_string()),
                primary: Some(AppServerRateWindow {
                    remaining_percent: Some(100),
                    ..AppServerRateWindow::default()
                }),
                secondary: Some(AppServerRateWindow {
                    remaining_percent: Some(35),
                    ..AppServerRateWindow::default()
                }),
                ..AppServerRateLimitSnapshot::default()
            },
        );

        let probe = AppServerProbeRecord {
            fetched_at: "2026-04-08T06:30:00Z".to_string(),
            rate_limits_by_limit_id: by_limit,
            ..AppServerProbeRecord::default()
        };

        let summary = app_server_quota_summary_from_probe(&probe).expect("summary exists");
        assert_eq!(summary.state, "OK");
        assert_eq!(summary.five_remaining, 100);
        assert_eq!(summary.seven_remaining, 35);
    }

    #[test]
    fn app_server_quota_summary_keeps_live_free_style_limits_for_paid_account() {
        let probe = AppServerProbeRecord {
            fetched_at: "2026-04-08T06:30:00Z".to_string(),
            account: Some(AppServerAccountSnapshot {
                email: Some("demo@example.com".to_string()),
                plan_type: Some("plus".to_string()),
                ..AppServerAccountSnapshot::default()
            }),
            rate_limits: Some(AppServerRateLimitSnapshot {
                plan_type: Some("free".to_string()),
                primary: Some(AppServerRateWindow {
                    remaining_percent: Some(100),
                    ..AppServerRateWindow::default()
                }),
                secondary: None,
                ..AppServerRateLimitSnapshot::default()
            }),
            ..AppServerProbeRecord::default()
        };

        let summary = app_server_quota_summary_from_probe(&probe).expect("summary exists");
        assert_eq!(summary.state, "FREE");
        assert_eq!(summary.five_remaining, 100);
        assert_eq!(summary.seven_remaining, -1);
    }

    #[test]
    fn update_metadata_from_probe_clears_stale_free_plan_block_for_paid_probe() {
        let _guard = env_lock();
        let env = test_env("probe-clears-stale-free-block");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team",
                "lane_source": "quota_cache",
                "last_known_plan_type": "team",
                "last_known_plan_tier": "team",
                "route_blocked_reason": "free_plan",
                "free_plan_since": "2026-04-10T19:55:45Z",
                "entitlements": [
                    {
                        "entitlement_key": "free",
                        "lane_key": "free",
                        "lane_source": "quota_cache",
                        "lane_last_confirmed_at": "2026-04-10T19:55:45Z",
                        "last_known_plan_type": "free"
                    }
                ]
            }),
        );

        let existing = read_metadata(&env.metadata_file("demo"));
        let probe = AppServerProbeRecord {
            fetched_at: "2026-04-11T21:41:44Z".to_string(),
            account: Some(AppServerAccountSnapshot {
                email: Some("demo@example.com".to_string()),
                plan_type: Some("team".to_string()),
                ..AppServerAccountSnapshot::default()
            }),
            ..AppServerProbeRecord::default()
        };

        update_metadata_from_probe(&env, "demo", &existing, &probe).expect("probe update");

        let updated = read_metadata(&env.metadata_file("demo"));
        assert_eq!(updated.last_known_plan_type, "team");
        assert_eq!(updated.route_blocked_reason, "");
        assert_eq!(updated.free_plan_since, "");
        assert!(
            updated
                .entitlements
                .iter()
                .any(|item| item.lane_key == "team" && item.lane_source == "app_server")
        );
    }

    #[test]
    fn cached_quota_summary_can_fall_back_to_merged_cliproxy_snapshot() {
        let _guard = env_lock();
        let env = test_env("cached-quota-merged-cliproxy-fallback");
        write_test_account(
            &env,
            "demo-team",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo-team",
                "lane_key": "team",
                "last_known_plan_type": "team"
            }),
        );

        let state_home = env.base_home.join("cli-proxy-plus");
        let repo_home = env.base_home.join("Developer").join("cli-proxy-plus");
        fs::create_dir_all(state_home.join("logs")).expect("create state logs");
        fs::create_dir_all(repo_home.join("logs")).expect("create repo logs");

        fs::write(
            repo_home.join("logs").join("codex-usage.latest.json"),
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "email": "demo@example.com",
                        "identity_key": "account:demo-plus",
                        "lane_key": "plus",
                        "record_key": "account:demo-plus::plus",
                        "quota": {
                            "plan_type": "plus",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 88},
                            "secondary_window": {"remaining_percent": 55}
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize repo snapshot"),
        )
        .expect("write repo snapshot");

        fs::write(
            state_home.join("logs").join("codex-usage.latest.json"),
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "email": "demo@example.com",
                        "source_account": "demo-team",
                        "planType": "team",
                        "planTier": "team",
                        "quota": {
                            "plan_type": "team",
                            "plan_tier": "team",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 77},
                            "secondary_window": {"remaining_percent": 44}
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize state snapshot"),
        )
        .expect("write state snapshot");

        unsafe {
            std::env::set_var("CLIPROXY_STATE_HOME", &state_home);
            std::env::set_var("CLIPROXY_REPO_HOME", &repo_home);
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("CLIPROXY_CODEX_USAGE_SNAPSHOT");
            std::env::remove_var("CLIPROXY_HOME");
        }

        let summary = cached_quota_summary(&env, "demo-team")
            .expect("summary result")
            .expect("summary exists");

        unsafe {
            std::env::remove_var("CLIPROXY_STATE_HOME");
            std::env::remove_var("CLIPROXY_REPO_HOME");
        }

        assert_eq!(summary.state, "OK");
        assert_eq!(summary.five_remaining, 77);
        assert_eq!(summary.seven_remaining, 44);
    }

    #[test]
    fn best_account_for_smart_resume_ignores_stale_cache() {
        let _guard = env_lock();
        let env = test_env("smart-resume-stale-cache");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus"
            }),
        );

        let cache_path = env.root.join("snapshot.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "email": "demo@example.com",
                        "identity_key": "account:demo",
                        "lane_key": "plus",
                        "record_key": "account:demo::plus",
                        "quota": {
                            "plan_type": "plus",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 99},
                            "secondary_window": {"remaining_percent": 99}
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");

        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
            std::env::set_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS", "0");
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
        assert_eq!(
            best_account_for_smart_resume(&env).expect("best account"),
            Some("demo".to_string())
        );
        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS");
        }
    }

    #[test]
    fn weak_cached_rows_do_not_drive_smart_resume() {
        let _guard = env_lock();
        let env = test_env("smart-resume-weak-cache");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus"
            }),
        );

        let cache_path = env.root.join("snapshot.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "email": "demo@example.com",
                        "quota": {
                            "source": "app_server",
                            "fetched_at": "2026-04-04T10:00:00Z",
                            "plan_type": "plus",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 99},
                            "secondary_window": {"remaining_percent": 99}
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");

        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
            std::env::set_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS", "9999");
        }
        assert!(
            !should_use_active_account_for_smart_resume(&env, "demo")
                .expect("weak cached row should not auto-drive active account")
        );
        assert_eq!(
            best_account_for_smart_resume(&env).expect("best account"),
            None
        );
        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS");
        }
    }

    #[test]
    fn best_sibling_lane_for_smart_resume_prefers_same_identity_before_global_fallback() {
        let _guard = env_lock();
        let env = test_env("smart-resume-sibling-lane");
        write_test_account(
            &env,
            "demo-plus",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus"
            }),
        );
        write_test_account(
            &env,
            "demo-team",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );
        write_test_account(
            &env,
            "other-plus",
            &json!({
                "label": "other",
                "email": "other@example.com",
                "identity_key": "account:other",
                "lane_key": "plus"
            }),
        );

        let cache_path = env.root.join("snapshot.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "email": "demo@example.com",
                        "identity_key": "account:demo",
                        "lane_key": "plus",
                        "record_key": "account:demo::plus",
                        "quota": {
                            "plan_type": "plus",
                            "allowed": false,
                            "limit_reached": true,
                            "primary_window": {"remaining_percent": 0},
                            "secondary_window": {"remaining_percent": 10}
                        },
                        "alerts": ["weekly-exhausted"]
                    },
                    {
                        "email": "demo@example.com",
                        "identity_key": "account:demo",
                        "lane_key": "team",
                        "record_key": "account:demo::team",
                        "quota": {
                            "plan_type": "team",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 35},
                            "secondary_window": {"remaining_percent": 80}
                        },
                        "alerts": ["low-primary"]
                    },
                    {
                        "email": "other@example.com",
                        "identity_key": "account:other",
                        "lane_key": "plus",
                        "record_key": "account:other::plus",
                        "quota": {
                            "plan_type": "plus",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 99},
                            "secondary_window": {"remaining_percent": 99}
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");

        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
            std::env::set_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS", "9999");
        }
        assert_eq!(
            best_sibling_lane_for_smart_resume(&env, "demo-plus").expect("sibling lane"),
            Some("demo-team".to_string())
        );
        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS");
        }
    }

    #[test]
    fn quota_prewarm_starts_for_stale_cache_and_throttles_repeats() {
        let _guard = env_lock();
        let env = test_env("quota-prewarm");
        let quota_bin = env.base_home.join("quota-tool.sh");
        let marker = env.base_home.join("quota-prewarm.log");
        fs::write(
            &quota_bin,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n",
                marker.display()
            ),
        )
        .expect("write quota tool");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&quota_bin)
                .expect("quota tool meta")
                .permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&quota_bin, perms).expect("set quota tool perms");
        }

        let cache_path = env.base_home.join("codex-usage.latest.json");
        fs::write(&cache_path, "{}\n").expect("write cache");

        unsafe {
            std::env::set_var("CODEX_QUOTA_TOOL", &quota_bin);
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
            std::env::set_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS", "0");
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
        assert!(
            maybe_start_quota_prewarm(&env).expect("start prewarm"),
            "stale cache should trigger background warm"
        );
        std::thread::sleep(std::time::Duration::from_millis(250));
        let first = fs::read_to_string(&marker).expect("read prewarm marker");
        assert!(
            first.contains("--all --json"),
            "unexpected prewarm args: {first}"
        );

        assert!(
            !maybe_start_quota_prewarm(&env).expect("throttled prewarm"),
            "repeat call should throttle while the recent attempt is still warm"
        );
        let second = fs::read_to_string(&marker).expect("read throttled marker");
        assert_eq!(first, second, "throttled call should not spawn again");

        unsafe {
            std::env::remove_var("CODEX_QUOTA_TOOL");
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS");
        }
    }

    #[test]
    fn runtime_cleanup_starts_in_background_and_throttles_repeats() {
        let _guard = env_lock();
        let env = test_env("runtime-cleanup-prewarm");
        let cleanup_bin = env.base_home.join("runtime-cleanup-tool.sh");
        let marker = env.base_home.join("runtime-cleanup.log");
        fs::write(
            &cleanup_bin,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n",
                marker.display()
            ),
        )
        .expect("write runtime cleanup tool");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&cleanup_bin)
                .expect("runtime cleanup tool meta")
                .permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&cleanup_bin, perms).expect("set runtime cleanup perms");
        }

        assert!(
            maybe_start_runtime_cleanup_with_binary(&env, &cleanup_bin, "launch")
                .expect("start runtime cleanup"),
            "first launch should start background runtime cleanup"
        );
        std::thread::sleep(std::time::Duration::from_millis(250));
        let first = fs::read_to_string(&marker).expect("read runtime cleanup marker");
        assert!(
            first.contains("runtime-cleanup --quiet"),
            "unexpected runtime cleanup args: {first}"
        );

        assert!(
            !maybe_start_runtime_cleanup_with_binary(&env, &cleanup_bin, "launch")
                .expect("throttled runtime cleanup"),
            "repeat call should throttle while cleanup is still warm"
        );
        let second = fs::read_to_string(&marker).expect("read throttled runtime cleanup marker");
        assert_eq!(
            first, second,
            "throttled runtime cleanup should not spawn a second process"
        );
    }

    #[test]
    fn cached_error_probes_expire_faster_than_healthy_probes() {
        let fresh_ok = AppServerProbeRecord {
            fetched_at: now_rfc3339(),
            error: None,
            ..AppServerProbeRecord::default()
        };
        assert!(probe_is_fresh(&fresh_ok, 60));

        let eleven_seconds_ago = (Utc::now() - chrono::Duration::seconds(11)).to_rfc3339();
        let cached_error = AppServerProbeRecord {
            fetched_at: eleven_seconds_ago,
            error: Some("401 token_expired".to_string()),
            ..AppServerProbeRecord::default()
        };
        assert!(
            !probe_is_fresh(&cached_error, 60),
            "error probes should stop being treated as fresh after the short retry window"
        );
    }

    #[test]
    fn account_list_reuses_cached_app_server_probe_instead_of_blocking_on_refresh() {
        let _guard = env_lock();
        let env = test_env("refresh-stale-list-probe");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );
        let stale_probe_time = (Utc::now() - chrono::Duration::minutes(5)).to_rfc3339();
        write_probe(
            &probe_path(&env.base_home, "demo"),
            &AppServerProbeRecord {
                fetched_at: stale_probe_time.clone(),
                account_id: "demo".to_string(),
                account: Some(AppServerAccountSnapshot {
                    email: Some("demo@example.com".to_string()),
                    plan_type: Some("team".to_string()),
                    ..AppServerAccountSnapshot::default()
                }),
                ..AppServerProbeRecord::default()
            },
        )
        .expect("write stale probe");

        let refreshed = cached_or_missing_app_server_probe(&env, "demo").expect("probe result");

        assert_eq!(
            refreshed.fetched_at, stale_probe_time,
            "account list should reuse cached probes instead of blocking on a live refresh"
        );
    }

    #[test]
    fn account_list_refreshes_stopped_probe_once_reset_has_passed() {
        let _guard = env_lock();
        let env = test_env("refresh-reset-passed-list-probe");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );
        write_probe(
            &probe_path(&env.base_home, "demo"),
            &AppServerProbeRecord {
                fetched_at: now_rfc3339(),
                account_id: "demo".to_string(),
                account: Some(AppServerAccountSnapshot {
                    email: Some("demo@example.com".to_string()),
                    plan_type: Some("team".to_string()),
                    ..AppServerAccountSnapshot::default()
                }),
                rate_limits: Some(AppServerRateLimitSnapshot {
                    plan_type: Some("team".to_string()),
                    primary: Some(AppServerRateWindow {
                        remaining_percent: Some(0),
                        resets_at: Some((Utc::now() - chrono::Duration::minutes(5)).to_rfc3339()),
                        ..AppServerRateWindow::default()
                    }),
                    secondary: Some(AppServerRateWindow {
                        remaining_percent: Some(54),
                        resets_at: Some((Utc::now() + chrono::Duration::days(5)).to_rfc3339()),
                        ..AppServerRateWindow::default()
                    }),
                    ..AppServerRateLimitSnapshot::default()
                }),
                ..AppServerProbeRecord::default()
            },
        )
        .expect("write stale stop probe");

        let refreshed_probe = AppServerProbeRecord {
            fetched_at: "2026-04-13T18:12:49Z".to_string(),
            account_id: "demo".to_string(),
            account: Some(AppServerAccountSnapshot {
                email: Some("demo@example.com".to_string()),
                plan_type: Some("team".to_string()),
                ..AppServerAccountSnapshot::default()
            }),
            rate_limits: Some(AppServerRateLimitSnapshot {
                plan_type: Some("team".to_string()),
                primary: Some(AppServerRateWindow {
                    remaining_percent: Some(100),
                    resets_at: Some("2026-04-13T23:12:49Z".to_string()),
                    ..AppServerRateWindow::default()
                }),
                secondary: Some(AppServerRateWindow {
                    remaining_percent: Some(54),
                    resets_at: Some("2026-04-18T21:49:45Z".to_string()),
                    ..AppServerRateWindow::default()
                }),
                ..AppServerRateLimitSnapshot::default()
            }),
            ..AppServerProbeRecord::default()
        };
        test_set_account_list_probe_refresh_override(refreshed_probe.clone());

        let refreshed = cached_or_missing_app_server_probe(&env, "demo").expect("probe result");

        assert_eq!(
            refreshed.fetched_at, refreshed_probe.fetched_at,
            "account list should refresh a STOP probe once its reset time has already passed"
        );
        assert_eq!(
            app_server_quota_summary_from_probe(&refreshed)
                .expect("refreshed quota summary")
                .state,
            "OK"
        );
    }

    #[test]
    fn autodetects_cliproxy_tools_without_shell_env() {
        let _guard = env_lock();
        let env = test_env("cliproxy-autodetect");
        let cliproxy = env.root.join("cli-proxy-plus");
        fs::create_dir_all(cliproxy.join("logs")).expect("create logs dir");
        fs::write(cliproxy.join("codex-usage"), "#!/bin/sh\n").expect("write codex-usage");
        fs::write(cliproxy.join("ai-usage"), "#!/bin/sh\n").expect("write ai-usage");
        fs::write(cliproxy.join("ai-usage-live"), "#!/bin/sh\n").expect("write ai-usage-live");
        fs::write(
            cliproxy.join("logs").join("codex-usage.latest.json"),
            "{\"accounts\":[]}\n",
        )
        .expect("write quota cache");

        unsafe {
            std::env::set_var("CLIPROXY_HOME", &cliproxy);
            std::env::remove_var("CODEX_QUOTA_TOOL");
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("AI_USAGE_TOOL");
            std::env::remove_var("AI_USAGE_LIVE_TOOL");
        }

        assert_eq!(
            quota_tool().as_deref(),
            Some(canonicalize_for_assert(cliproxy.join("codex-usage")).as_path())
        );
        assert_eq!(
            usage_tool(false).as_deref(),
            Some(canonicalize_for_assert(cliproxy.join("ai-usage")).as_path())
        );
        assert_eq!(
            usage_tool(true).as_deref(),
            Some(canonicalize_for_assert(cliproxy.join("ai-usage-live")).as_path())
        );
        assert_eq!(
            quota_cache_file().as_deref(),
            Some(
                canonicalize_for_assert(cliproxy.join("logs").join("codex-usage.latest.json"))
                    .as_path()
            )
        );

        unsafe {
            std::env::remove_var("CLIPROXY_HOME");
        }
    }

    #[test]
    fn cliproxy_auth_dir_prefers_repo_auths_over_state_home() {
        let _guard = env_lock();
        let env = test_env("cliproxy-auth-prefer-repo");
        let state_home = env.base_home.join("cli-proxy-plus-state");
        let repo_home = env.base_home.join("Developer").join("cli-proxy-plus");
        fs::create_dir_all(state_home.join("auths")).expect("create state auths");
        fs::create_dir_all(repo_home.join("auths")).expect("create repo auths");
        fs::write(repo_home.join("codex-usage"), "#!/bin/sh\n").expect("write repo codex-usage");

        unsafe {
            std::env::set_var("CLIPROXY_STATE_HOME", &state_home);
            std::env::set_var("CLIPROXY_REPO_HOME", &repo_home);
            std::env::remove_var("CLIPROXY_HOME");
        }

        assert_eq!(
            cliproxy_auth_dir().as_deref(),
            Some(canonicalize_for_assert(repo_home.join("auths")).as_path())
        );

        unsafe {
            std::env::remove_var("CLIPROXY_STATE_HOME");
            std::env::remove_var("CLIPROXY_REPO_HOME");
        }
    }

    #[test]
    fn quota_cache_prefers_richer_repo_snapshot_over_sparse_state_snapshot() {
        let _guard = env_lock();
        let env = test_env("cliproxy-cache-prefer-rich");
        let state_home = env.base_home.join("cli-proxy-plus-state");
        let repo_home = env.base_home.join("Developer").join("cli-proxy-plus");
        fs::create_dir_all(state_home.join("logs")).expect("create state logs");
        fs::create_dir_all(repo_home.join("logs")).expect("create repo logs");
        fs::write(repo_home.join("codex-usage"), "#!/bin/sh\n").expect("write repo codex-usage");
        fs::write(
            state_home.join("logs").join("codex-usage.latest.json"),
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "label": "demo",
                        "email": "demo@example.com",
                        "source_account": "demo"
                    }
                ]
            }))
            .expect("serialize sparse cache"),
        )
        .expect("write sparse cache");
        fs::write(
            repo_home.join("logs").join("codex-usage.latest.json"),
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "label": "demo [plus]",
                        "email": "demo@example.com",
                        "source_account": "demo",
                        "lane_key": "plus",
                        "record_key": "email:demo@example.com::plus"
                    },
                    {
                        "label": "demo [team]",
                        "email": "demo@example.com",
                        "source_account": "demo",
                        "lane_key": "team",
                        "record_key": "email:demo@example.com::team"
                    }
                ]
            }))
            .expect("serialize rich cache"),
        )
        .expect("write rich cache");

        unsafe {
            std::env::set_var("CLIPROXY_STATE_HOME", &state_home);
            std::env::set_var("CLIPROXY_REPO_HOME", &repo_home);
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("CLIPROXY_HOME");
        }

        assert_eq!(
            quota_cache_file().as_deref(),
            Some(
                canonicalize_for_assert(repo_home.join("logs").join("codex-usage.latest.json"))
                    .as_path()
            )
        );

        unsafe {
            std::env::remove_var("CLIPROXY_STATE_HOME");
            std::env::remove_var("CLIPROXY_REPO_HOME");
        }
    }

    #[test]
    fn cliproxy_usage_snapshot_prefers_richer_repo_snapshot_over_sparse_state_snapshot() {
        let _guard = env_lock();
        let env = test_env("cliproxy-usage-snapshot-prefer-rich");
        let state_home = env.base_home.join("cli-proxy-plus-state");
        let repo_home = env.base_home.join("Developer").join("cli-proxy-plus");
        fs::create_dir_all(state_home.join("logs")).expect("create state logs");
        fs::create_dir_all(repo_home.join("logs")).expect("create repo logs");

        fs::write(
            state_home.join("logs").join("codex-usage.latest.json"),
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "label": "demo",
                        "email": "demo@example.com",
                        "source_account": "demo"
                    }
                ]
            }))
            .expect("serialize sparse cache"),
        )
        .expect("write sparse cache");
        fs::write(
            repo_home.join("logs").join("codex-usage.latest.json"),
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "label": "demo [plus]",
                        "email": "demo@example.com",
                        "source_account": "demo-plus",
                        "lane_key": "plus",
                        "record_key": "email:demo@example.com::plus",
                        "quota": {
                            "plan_type": "plus",
                            "primary_window": {"remaining_percent": 80},
                            "secondary_window": {"remaining_percent": 50}
                        }
                    },
                    {
                        "label": "demo [team]",
                        "email": "demo@example.com",
                        "source_account": "demo-team",
                        "lane_key": "team",
                        "record_key": "email:demo@example.com::team",
                        "quota": {
                            "plan_type": "team",
                            "primary_window": {"remaining_percent": 40},
                            "secondary_window": {"remaining_percent": 90}
                        }
                    }
                ]
            }))
            .expect("serialize rich cache"),
        )
        .expect("write rich cache");

        unsafe {
            std::env::set_var("CLIPROXY_STATE_HOME", &state_home);
            std::env::set_var("CLIPROXY_REPO_HOME", &repo_home);
            std::env::remove_var("CLIPROXY_CODEX_USAGE_SNAPSHOT");
            std::env::remove_var("CLIPROXY_HOME");
        }

        let snapshot = load_cliproxy_usage_snapshot(&env).expect("usage snapshot");
        assert_eq!(snapshot.accounts.len(), 2);
        assert_eq!(snapshot.accounts[0].source_account, "demo-plus");
        assert_eq!(snapshot.accounts[1].source_account, "demo-team");

        unsafe {
            std::env::remove_var("CLIPROXY_STATE_HOME");
            std::env::remove_var("CLIPROXY_REPO_HOME");
        }
    }

    #[test]
    fn cliproxy_usage_snapshot_overlays_live_quota_from_secondary_snapshot() {
        let _guard = env_lock();
        let env = test_env("cliproxy-usage-snapshot-overlay-quota");
        let state_home = env.base_home.join("cli-proxy-plus-state");
        let repo_home = env.base_home.join("Developer").join("cli-proxy-plus");
        fs::create_dir_all(state_home.join("logs")).expect("create state logs");
        fs::create_dir_all(repo_home.join("logs")).expect("create repo logs");

        fs::write(
            repo_home.join("logs").join("codex-usage.latest.json"),
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "label": "demo [plus]",
                        "email": "demo@example.com",
                        "source_account": "demo-plus",
                        "lane_key": "plus",
                        "record_key": "email:demo@example.com::plus",
                        "planType": "plus",
                        "planTier": "plus",
                        "quota": null,
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize repo snapshot"),
        )
        .expect("write repo snapshot");
        fs::write(
            state_home.join("logs").join("codex-usage.latest.json"),
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "label": "demo",
                        "email": "demo@example.com",
                        "source_account": "demo-plus",
                        "planType": "plus",
                        "planTier": "plus",
                        "quota": {
                            "plan_type": "plus",
                            "plan_tier": "plus",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 81},
                            "secondary_window": {"remaining_percent": 44}
                        },
                        "alerts": ["low-5h:81%"]
                    }
                ]
            }))
            .expect("serialize state snapshot"),
        )
        .expect("write state snapshot");

        unsafe {
            std::env::set_var("CLIPROXY_STATE_HOME", &state_home);
            std::env::set_var("CLIPROXY_REPO_HOME", &repo_home);
            std::env::remove_var("CLIPROXY_CODEX_USAGE_SNAPSHOT");
            std::env::remove_var("CLIPROXY_HOME");
        }

        let snapshot = load_cliproxy_usage_snapshot(&env).expect("usage snapshot");
        let account = snapshot
            .accounts
            .into_iter()
            .find(|row| row.email == "demo@example.com")
            .expect("merged account");
        assert_eq!(cliproxy_window_remaining(&account.quota.primary_window), 81);
        assert_eq!(
            cliproxy_window_remaining(&account.quota.secondary_window),
            44
        );
        assert_eq!(account.alerts, vec!["low-5h:81%".to_string()]);

        unsafe {
            std::env::remove_var("CLIPROXY_STATE_HOME");
            std::env::remove_var("CLIPROXY_REPO_HOME");
        }
    }

    #[test]
    fn install_target_respects_explicit_flags_and_no_profile() {
        let _guard = env_lock();
        let env = test_env("install-target-explicit");
        unsafe {
            std::env::set_var("CDX_WRAPPER_BIN_DIR", env.base_home.join("ignored-bin"));
            std::env::set_var("CDX_WRAPPER_RC_FILE", env.base_home.join("ignored-profile"));
            std::env::set_var("CDX_WRAPPER_SHELL", "zsh");
        }

        let target = resolve_install_target(
            &env,
            &InstallArgs {
                shell: Some("powershell".to_string()),
                bin_dir: Some(env.base_home.join("custom-bin")),
                profile: Some(env.base_home.join("custom.ps1")),
                no_profile: true,
            },
        )
        .expect("resolve install target");

        assert_eq!(target.shell, ShellKind::PowerShell);
        assert_eq!(target.bin_dir, env.base_home.join("custom-bin"));
        assert_eq!(target.profile, None);

        unsafe {
            std::env::remove_var("CDX_WRAPPER_BIN_DIR");
            std::env::remove_var("CDX_WRAPPER_RC_FILE");
            std::env::remove_var("CDX_WRAPPER_SHELL");
        }
    }

    #[test]
    fn install_target_skips_shell_profile_by_default() {
        let _guard = env_lock();
        let env = test_env("install-target-default-no-profile");
        unsafe {
            std::env::set_var("CDX_WRAPPER_BIN_DIR", env.base_home.join("ignored-bin"));
            std::env::set_var("CDX_WRAPPER_RC_FILE", env.base_home.join("ignored-profile"));
            std::env::set_var("CDX_WRAPPER_SHELL", "zsh");
        }

        let target =
            resolve_install_target(&env, &InstallArgs::default()).expect("resolve install target");

        assert_eq!(target.shell, ShellKind::Zsh);
        assert_eq!(target.bin_dir, env.base_home.join("ignored-bin"));
        assert_eq!(target.profile, None);

        unsafe {
            std::env::remove_var("CDX_WRAPPER_BIN_DIR");
            std::env::remove_var("CDX_WRAPPER_RC_FILE");
            std::env::remove_var("CDX_WRAPPER_SHELL");
        }
    }

    #[test]
    fn render_posix_launcher_shims_use_rust_front_door() {
        let launcher = render_posix_launcher(
            "cdx",
            Path::new("/tmp/cdx"),
            Path::new("/tmp/cdxr"),
            Path::new("/tmp/codex-account"),
            Path::new("/tmp/codex-auth"),
        );
        assert!(launcher.contains("CDX_BIN=${CDX_BIN:-\"/tmp/cdx\"}"));
        assert!(launcher.contains("exec \"$CDX_BIN\" \"$@\""));

        let resume_launcher = render_posix_launcher(
            "cdxr",
            Path::new("/tmp/cdx"),
            Path::new("/tmp/cdxr"),
            Path::new("/tmp/codex-account"),
            Path::new("/tmp/codex-auth"),
        );
        assert!(resume_launcher.contains("CDXR_BIN=${CDXR_BIN:-\"/tmp/cdxr\"}"));
        assert!(resume_launcher.contains("exec \"$CDXR_BIN\" \"$@\""));

        let quota_launcher = render_posix_launcher(
            "cdxquota",
            Path::new("/tmp/cdx"),
            Path::new("/tmp/cdxr"),
            Path::new("/tmp/codex-account"),
            Path::new("/tmp/codex-auth"),
        );
        assert!(quota_launcher.contains("exec \"$CODEX_ACCOUNT_BIN\" \"quota\" \"$@\""));
    }

    #[test]
    fn render_windows_launchers_use_rust_front_door() {
        let cmd = render_cmd_launcher(
            "cdx",
            Path::new(r"C:\bin\cdx.exe"),
            Path::new(r"C:\bin\cdxr.exe"),
            Path::new(r"C:\bin\codex-account.exe"),
            Path::new(r"C:\bin\codex-auth.exe"),
        );
        assert!(cmd.contains("set \"CDX_BIN=C:\\bin\\cdx.exe\""));
        assert!(cmd.contains("\"%CDX_BIN%\" %*"));

        let ps1 = render_powershell_launcher(
            "cdxr",
            Path::new(r"C:\bin\cdx.exe"),
            Path::new(r"C:\bin\cdxr.exe"),
            Path::new(r"C:\bin\codex-account.exe"),
            Path::new(r"C:\bin\codex-auth.exe"),
        );
        assert!(ps1.contains("$cdxrBin = if ($env:CDXR_BIN)"));
        assert!(ps1.contains("& $cdxrBin @Args"));

        let auth_ps1 = render_powershell_launcher(
            "cdxmirror",
            Path::new(r"C:\bin\cdx.exe"),
            Path::new(r"C:\bin\cdxr.exe"),
            Path::new(r"C:\bin\codex-account.exe"),
            Path::new(r"C:\bin\codex-auth.exe"),
        );
        assert!(auth_ps1.contains("$codexAuthBin = if ($env:CODEX_AUTH_BIN)"));
        assert!(auth_ps1.contains("& $codexAuthBin mirror-base @Args"));
    }

    #[test]
    fn picker_state_hides_free_rows_when_paid_rows_exist() {
        let _guard = env_lock();
        let env = test_env("picker-state-free-hidden");
        write_test_account(
            &env,
            "paid",
            &json!({
                "label": "paid",
                "email": "paid@example.com",
                "identity_key": "account:paid",
                "lane_key": "plus"
            }),
        );
        write_test_account(
            &env,
            "freebie",
            &json!({
                "label": "freebie",
                "email": "free@example.com",
                "identity_key": "account:free",
                "lane_key": "free",
                "note": "imported from cli-proxy-plus"
            }),
        );

        let cache_path = env.root.join("snapshot.json");
        fs::write(
            &cache_path,
            serde_json::to_string_pretty(&json!({
                "accounts": [
                    {
                        "source_account": "paid",
                        "email": "paid@example.com",
                        "identity_key": "account:paid",
                        "lane_key": "plus",
                        "record_key": "account:paid::plus",
                        "quota": {
                            "plan_type": "plus",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 87},
                            "secondary_window": {"remaining_percent": 44}
                        },
                        "alerts": []
                    },
                    {
                        "source_account": "freebie",
                        "email": "free@example.com",
                        "identity_key": "account:free",
                        "lane_key": "free",
                        "record_key": "account:free::free",
                        "quota": {
                            "plan_type": "free",
                            "allowed": true,
                            "limit_reached": false
                        },
                        "alerts": []
                    }
                ]
            }))
            .expect("serialize cache"),
        )
        .expect("write cache");

        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
            std::env::set_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS", "9999");
        }

        let state = build_picker_state(&env).expect("picker state");
        assert_eq!(state.free_hidden, 1);
        assert_eq!(state.rows.len(), 1);
        assert_eq!(state.rows[0].account, "paid");

        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("CODEX_USAGE_CACHE_MAX_AGE_SECONDS");
        }
    }

    #[test]
    fn picker_state_marks_duplicate_accounts_and_main_tag() {
        let _guard = env_lock();
        let env = test_env("picker-state-tags");
        write_test_account(
            &env,
            "demo-a",
            &json!({
                "label": "demo",
                "email": "dup@example.com",
                "identity_key": "account:demo-a",
                "lane_key": "plus",
                "note": "main"
            }),
        );
        write_test_account(
            &env,
            "demo-b",
            &json!({
                "label": "demo",
                "email": "dup@example.com",
                "identity_key": "account:demo-b",
                "lane_key": "plus"
            }),
        );

        let state = build_picker_state(&env).expect("picker state");
        assert_eq!(state.rows.len(), 2);
        assert!(state.rows[0].tag.contains("main"));
        assert!(state.rows[0].tag.contains("dup"));
        assert!(state.rows[1].tag.contains("dup"));
        assert_ne!(state.rows[0].acct, state.rows[1].acct);
    }

    #[test]
    fn picker_state_marks_accounts_without_live_quota_as_saved() {
        let _guard = env_lock();
        let env = test_env("picker-state-saved");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );

        let state = build_picker_state(&env).expect("picker state");
        assert_eq!(state.rows.len(), 1);
        assert_eq!(state.rows[0].account, "demo");
        assert_eq!(state.rows[0].state, "SAVED");
        assert_eq!(state.rows[0].five, "-");
        assert_eq!(state.rows[0].seven, "-");
    }

    #[test]
    fn picker_state_includes_proxy_only_rows_from_snapshot() {
        let _guard = env_lock();
        let env = test_env("picker-state-proxy-only");
        let snapshot_path = env
            .base_home
            .join("cli-proxy-plus")
            .join("logs")
            .join("codex-usage.latest.json");
        write_cliproxy_usage_snapshot(
            &snapshot_path,
            &json!({
                "snapshot_at": "2026-04-04T22:00:00+07:00",
                "accounts": [
                    {
                        "identity": "email:proxy@example.com",
                        "email": "proxy@example.com",
                        "label": "proxy lane",
                        "source_account": "proxy-team",
                        "planType": "team",
                        "planTier": "team",
                        "quota": {
                            "plan_type": "team",
                            "plan_tier": "team",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 67},
                            "secondary_window": {"remaining_percent": 92}
                        },
                        "alerts": []
                    }
                ]
            }),
        );

        unsafe {
            std::env::set_var("CLIPROXY_CODEX_USAGE_SNAPSHOT", &snapshot_path);
        }
        let state = build_picker_state(&env).expect("picker state");
        unsafe {
            std::env::remove_var("CLIPROXY_CODEX_USAGE_SNAPSHOT");
        }

        assert_eq!(state.rows.len(), 1);
        assert_eq!(state.rows[0].account, "proxy-team");
        assert_eq!(state.rows[0].state, "OK");
        assert_eq!(state.rows[0].five, "67%");
        assert_eq!(state.rows[0].seven, "92%");
        assert!(state.rows[0].tag.contains("proxy"));
        assert!(state.rows[0].proxy_only);
    }

    #[test]
    fn picker_state_dedupes_local_rows_against_proxy_snapshot() {
        let _guard = env_lock();
        let env = test_env("picker-state-proxy-dedupe");
        write_test_account(
            &env,
            "demo-team",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "email:demo@example.com",
                "lane_key": "team",
                "last_known_plan_type": "team"
            }),
        );
        let snapshot_path = env
            .base_home
            .join("cli-proxy-plus")
            .join("logs")
            .join("codex-usage.latest.json");
        write_cliproxy_usage_snapshot(
            &snapshot_path,
            &json!({
                "snapshot_at": "2026-04-04T22:00:00+07:00",
                "accounts": [
                    {
                        "identity": "email:demo@example.com",
                        "email": "demo@example.com",
                        "label": "demo",
                        "source_account": "proxy-demo-team",
                        "planType": "team",
                        "planTier": "team",
                        "quota": {
                            "plan_type": "team",
                            "plan_tier": "team",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 51},
                            "secondary_window": {"remaining_percent": 80}
                        },
                        "alerts": []
                    }
                ]
            }),
        );

        unsafe {
            std::env::set_var("CLIPROXY_CODEX_USAGE_SNAPSHOT", &snapshot_path);
        }
        let state = build_picker_state(&env).expect("picker state");
        unsafe {
            std::env::remove_var("CLIPROXY_CODEX_USAGE_SNAPSHOT");
        }

        assert_eq!(state.rows.len(), 1);
        assert_eq!(state.rows[0].account, "demo-team");
        assert!(!state.rows[0].proxy_only);
    }

    #[test]
    fn resolve_account_can_materialize_proxy_visible_account() {
        let _guard = env_lock();
        let env = test_env("resolve-account-proxy-visible");
        let cliproxy_root = env.base_home.join("cli-proxy-plus");
        let auths = cliproxy_root.join("auths");
        fs::create_dir_all(&auths).expect("create auth dir");
        write_cliproxy_export(
            &auths.join("codex-proxy-team.json"),
            &json!({
                "access_token": "access",
                "refresh_token": "refresh",
                "id_token": fake_jwt(&json!({
                    "email": "proxy@example.com",
                    "sub": "user-proxy"
                })),
                "email": "proxy@example.com",
                "label": "proxy user",
                "source_account": "proxy-team",
                "lane_key": "team",
                "last_known_plan_type": "team",
                "lane_last_confirmed_at": "2026-04-04T22:00:00Z"
            }),
        );
        let snapshot_path = cliproxy_root.join("logs").join("codex-usage.latest.json");
        write_cliproxy_usage_snapshot(
            &snapshot_path,
            &json!({
                "snapshot_at": "2026-04-04T22:00:00+07:00",
                "accounts": [
                    {
                        "identity": "email:proxy@example.com",
                        "email": "proxy@example.com",
                        "label": "proxy user",
                        "source_account": "proxy-team",
                        "planType": "team",
                        "planTier": "team",
                        "quota": {
                            "plan_type": "team",
                            "plan_tier": "team",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 55},
                            "secondary_window": {"remaining_percent": 88}
                        },
                        "alerts": []
                    }
                ]
            }),
        );

        unsafe {
            std::env::set_var("CLIPROXY_HOME", &cliproxy_root);
            std::env::set_var("CLIPROXY_AUTH_HOME", &cliproxy_root);
            std::env::set_var("CLIPROXY_REPO_HOME", &cliproxy_root);
            std::env::set_var("CLIPROXY_STATE_HOME", &cliproxy_root);
            std::env::set_var("CLIPROXY_CODEX_USAGE_SNAPSHOT", &snapshot_path);
        }
        let resolved = resolve_account(&env, "proxy-team").expect("resolve proxy account");
        unsafe {
            std::env::remove_var("CLIPROXY_HOME");
            std::env::remove_var("CLIPROXY_AUTH_HOME");
            std::env::remove_var("CLIPROXY_REPO_HOME");
            std::env::remove_var("CLIPROXY_STATE_HOME");
            std::env::remove_var("CLIPROXY_CODEX_USAGE_SNAPSHOT");
        }

        assert_eq!(resolved, "proxy-team");
        assert!(env.auth_file("proxy-team").exists());
    }

    #[test]
    fn best_account_for_smart_resume_can_choose_proxy_only_row() {
        let _guard = env_lock();
        let env = test_env("smart-resume-proxy-only");
        let snapshot_path = env
            .base_home
            .join("cli-proxy-plus")
            .join("logs")
            .join("codex-usage.latest.json");
        write_cliproxy_usage_snapshot(
            &snapshot_path,
            &json!({
                "snapshot_at": "2026-04-04T22:00:00+07:00",
                "accounts": [
                    {
                        "identity": "email:warn@example.com",
                        "email": "warn@example.com",
                        "label": "warn",
                        "source_account": "warn-proxy",
                        "planType": "team",
                        "planTier": "team",
                        "quota": {
                            "plan_type": "team",
                            "plan_tier": "team",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 9},
                            "secondary_window": {"remaining_percent": 70}
                        },
                        "alerts": ["low-primary"]
                    },
                    {
                        "identity": "email:best@example.com",
                        "email": "best@example.com",
                        "label": "best",
                        "source_account": "best-proxy",
                        "planType": "team",
                        "planTier": "team",
                        "quota": {
                            "plan_type": "team",
                            "plan_tier": "team",
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 80},
                            "secondary_window": {"remaining_percent": 90}
                        },
                        "alerts": []
                    }
                ]
            }),
        );

        unsafe {
            std::env::set_var("CLIPROXY_CODEX_USAGE_SNAPSHOT", &snapshot_path);
        }
        let best = best_account_for_smart_resume(&env).expect("best proxy account");
        unsafe {
            std::env::remove_var("CLIPROXY_CODEX_USAGE_SNAPSHOT");
        }

        assert_eq!(best, Some("best-proxy".to_string()));
    }

    #[test]
    fn codex_env_command_sets_shared_runtime_roots() {
        let _guard = env_lock();
        let env = test_env("codex-env-runtime-roots");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus"
            }),
        );

        let fake_bin_dir = env.base_home.join("fake-bin");
        fs::create_dir_all(&fake_bin_dir).expect("fake bin dir");
        let fake_codex = fake_bin_dir.join("codex");
        fs::write(&fake_codex, "#!/bin/sh\nexit 0\n").expect("write fake codex");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&fake_codex)
                .expect("fake codex metadata")
                .permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&fake_codex, perms).expect("chmod fake codex");
        }
        let original_path = std::env::var_os("PATH");
        unsafe {
            std::env::set_var("PATH", fake_bin_dir.as_os_str());
        }
        let command = codex_env_command(&env, "demo").expect("command");
        match original_path {
            Some(path) => unsafe { std::env::set_var("PATH", path) },
            None => unsafe { std::env::remove_var("PATH") },
        }
        let envs = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().to_string(),
                    value
                        .map(|value| value.to_string_lossy().to_string())
                        .unwrap_or_default(),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();

        assert_eq!(
            envs.get("XDG_CACHE_HOME"),
            Some(&env.base_home.join(".cache").display().to_string())
        );
        assert_eq!(
            envs.get("XDG_DATA_HOME"),
            Some(&env.base_home.join(".local/share").display().to_string())
        );
        assert_eq!(
            envs.get("XDG_STATE_HOME"),
            Some(&env.base_home.join(".local/state").display().to_string())
        );
        assert_eq!(
            envs.get("NPM_CONFIG_CACHE"),
            Some(&env.base_home.join(".cache/npm").display().to_string())
        );
        assert_eq!(
            envs.get("PLAYWRIGHT_BROWSERS_PATH"),
            Some(
                &env.base_home
                    .join(".cache/ms-playwright")
                    .display()
                    .to_string()
            )
        );
    }

    #[test]
    fn ensure_shared_config_links_account_codex_state_back_to_global_home() {
        let env = test_env("shared-config-links");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus"
            }),
        );
        fs::create_dir_all(&env.global_codex_dir).expect("global codex dir");
        fs::write(&env.global_config_file, "model = 'gpt-5'\n").expect("global config");
        fs::write(&env.global_agents_file, "# agents\n").expect("global agents");
        fs::write(&env.global_history_file, "").expect("global history");
        fs::create_dir_all(&env.global_sessions_dir).expect("global sessions");
        fs::create_dir_all(&env.global_cache_dir).expect("global cache");
        fs::create_dir_all(&env.global_shell_snapshots_dir).expect("global shell snapshots");
        fs::create_dir_all(&env.global_sqlite_dir).expect("global sqlite");
        fs::create_dir_all(&env.global_tmp_dir).expect("global tmp");

        ensure_shared_config(&env, "demo").expect("ensure shared config");

        let account_codex = env.account_home("demo").join(".codex");
        assert_eq!(
            read_link_target(&account_codex.join("config.toml")).as_deref(),
            Some(env.global_config_file.as_path())
        );
        assert_eq!(
            read_link_target(&account_codex.join("history.jsonl")).as_deref(),
            Some(env.global_history_file.as_path())
        );
        assert_eq!(
            read_link_target(&account_codex.join("sessions")).as_deref(),
            Some(env.global_sessions_dir.as_path())
        );
    }

    #[test]
    fn ensure_shared_runtime_home_links_cache_and_state_roots() {
        let env = test_env("shared-runtime-home");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus"
            }),
        );
        fs::create_dir_all(env.base_home.join(".cache")).expect("base cache");
        fs::create_dir_all(env.base_home.join(".local/share")).expect("base share");
        fs::create_dir_all(env.base_home.join(".local/state")).expect("base state");

        ensure_shared_runtime_home(&env, "demo").expect("ensure shared runtime home");

        let home = env.account_home("demo");
        assert_eq!(
            read_link_target(&home.join(".cache")).as_deref(),
            Some(env.base_home.join(".cache").as_path())
        );
        assert_eq!(
            read_link_target(&home.join(".local/share")).as_deref(),
            Some(env.base_home.join(".local/share").as_path())
        );
        assert_eq!(
            read_link_target(&home.join(".local/state")).as_deref(),
            Some(env.base_home.join(".local/state").as_path())
        );
    }

    #[test]
    fn normalize_resume_args_rejects_unknown_full_session_id() {
        let env = test_env("normalize-resume-rejects-unknown-full-id");
        fs::create_dir_all(&env.global_codex_dir).expect("global codex dir");
        fs::write(
            &env.global_session_index_file,
            "{\"id\":\"019d58fc-6fef-7471-9457-3b9e840a5e08\",\"thread_name\":\"real thread\",\"updated_at\":\"2026-04-04T21:53:52Z\"}\n",
        )
        .expect("session index");

        let err = normalize_resume_args(
            &env,
            &[OsString::from("019d5925-5ee0-72d1-8562-892a8bf7682d")],
        )
        .expect_err("unknown full id should fail");
        assert!(
            err.to_string()
                .contains("unknown session id: 019d5925-5ee0-72d1-8562-892a8bf7682d")
        );
    }

    #[test]
    fn detects_full_session_ids() {
        assert!(is_full_session_id("019d5925-5ee0-72d1-8562-892a8bf7682d"));
        assert!(!is_full_session_id("019d5925"));
        assert!(!is_full_session_id("weekly-review"));
    }

    #[test]
    fn import_cliproxy_classifies_new_and_imports_account() {
        let _guard = env_lock();
        let env = test_env("cliproxy-import-new");
        let cliproxy = env.base_home.join("cli-proxy-plus").join("auths");
        fs::create_dir_all(env.base_home.join("cli-proxy-plus")).expect("create cliproxy root");
        fs::write(
            env.base_home.join("cli-proxy-plus").join("codex-usage"),
            "#!/bin/sh\n",
        )
        .expect("write codex-usage");
        write_cliproxy_export(
            &cliproxy.join("codex-foreign.json"),
            &json!({
                "type": "codex",
                "provider": "codex",
                "source": "cdx",
                "source_account": "foreign-account",
                "email": "foreign@example.com",
                "label": "foreign@example.com",
                "account_id": "acct-foreign",
                "auth_mode": "chatgpt",
                "last_refresh": "2026-04-03T00:00:00Z",
                "access_token": "access",
                "refresh_token": "refresh",
                "id_token": "header.payload.sig",
                "lane_key": "plus",
                "last_known_plan_type": "plus"
            }),
        );

        unsafe {
            std::env::set_var("CLIPROXY_HOME", env.base_home.join("cli-proxy-plus"));
        }
        run_import_cliproxy(&env, true, false, Vec::new()).expect("import succeeds");
        unsafe {
            std::env::remove_var("CLIPROXY_HOME");
        }

        assert!(env.auth_file("foreign-account").exists());
        let imported = read_metadata(&env.metadata_file("foreign-account"));
        assert_eq!(imported.email, "foreign@example.com");
        assert_eq!(imported.account_id, "acct-foreign");
        assert_eq!(imported.lane_key, "plus");
        assert_eq!(imported.last_known_plan_type, "plus");
    }

    #[test]
    fn import_cliproxy_classifies_existing_account_as_managed() {
        let _guard = env_lock();
        let env = test_env("cliproxy-import-managed");
        write_test_account(
            &env,
            "existing",
            &json!({
                "label": "existing",
                "email": "existing@example.com",
                "account_id": "acct-existing",
                "identity_key": "account:acct-existing",
                "lane_key": "plus"
            }),
        );
        let export = CliproxyCodexExport {
            source_account: "foreign-existing".to_string(),
            email: "existing@example.com".to_string(),
            account_id: "acct-existing".to_string(),
            lane_key: "plus".to_string(),
            access_token: "access".to_string(),
            refresh_token: "refresh".to_string(),
            id_token: "header.payload.sig".to_string(),
            ..CliproxyCodexExport::default()
        };
        let row = classify_cliproxy_export(
            &env,
            &existing_accounts_by_identity(&env).expect("existing accounts"),
            &export,
            "codex-foreign-existing.json",
        );
        assert_eq!(row.disposition, CliproxyImportDisposition::Managed);
        assert_eq!(row.existing_account.as_deref(), Some("existing"));
    }

    #[test]
    fn import_cliproxy_classifies_conflicting_email() {
        let _guard = env_lock();
        let env = test_env("cliproxy-import-conflict");
        write_test_account(
            &env,
            "existing",
            &json!({
                "label": "existing",
                "email": "shared@example.com",
                "account_id": "acct-existing",
                "identity_key": "account:acct-existing",
                "lane_key": "plus"
            }),
        );
        let export = CliproxyCodexExport {
            source_account: "foreign-conflict".to_string(),
            email: "shared@example.com".to_string(),
            account_id: "acct-other".to_string(),
            lane_key: "plus".to_string(),
            access_token: "access".to_string(),
            refresh_token: "refresh".to_string(),
            id_token: "header.payload.sig".to_string(),
            ..CliproxyCodexExport::default()
        };
        let row = classify_cliproxy_export(
            &env,
            &existing_accounts_by_identity(&env).expect("existing accounts"),
            &export,
            "codex-foreign-conflict.json",
        );
        assert_eq!(row.disposition, CliproxyImportDisposition::Conflict);
        assert_eq!(row.existing_account.as_deref(), Some("existing"));
    }

    #[test]
    fn resolved_accounts_hide_unscoped_lane_when_workspace_scoped_rows_exist() {
        let _guard = env_lock();
        let env = test_env("workspace-scope-dedupe");
        write_test_account(
            &env,
            "pweter-generic",
            &json!({
                "label": "pweter",
                "email": "pweter@example.com",
                "identity_key": "user:user-pweter",
                "lane_key": "team"
            }),
        );
        write_test_account(
            &env,
            "pweter-personal",
            &json!({
                "label": "pweter",
                "email": "pweter@example.com",
                "identity_key": "user:user-pweter",
                "workspace_key": "org:personal",
                "workspace_title": "Personal",
                "lane_key": "team"
            }),
        );
        write_test_account(
            &env,
            "pweter-styx",
            &json!({
                "label": "pweter",
                "email": "pweter@example.com",
                "identity_key": "user:user-pweter",
                "workspace_key": "org:styx",
                "workspace_title": "Styx",
                "lane_key": "team"
            }),
        );

        let visible = resolved_account_metas(&env).expect("resolved accounts");
        let accounts = visible
            .iter()
            .map(|row| row.account.as_str())
            .collect::<Vec<_>>();
        let rendered = visible
            .iter()
            .map(|row| rendered_display_name(&row.account, &row.metadata, &visible))
            .collect::<Vec<_>>();

        assert!(!accounts.contains(&"pweter-generic"));
        assert!(accounts.contains(&"pweter-personal"));
        assert!(accounts.contains(&"pweter-styx"));
        assert!(rendered.contains(&"pweter [team @ Personal]".to_string()));
        assert!(rendered.contains(&"pweter [team @ Styx]".to_string()));
    }

    #[test]
    fn auto_import_cliproxy_api_preserves_distinct_users_with_shared_account_id() {
        let _guard = env_lock();
        let env = test_env("cliproxy-api-shared-account-id");
        let cliproxy_api = env.base_home.join(".cli-proxy-api");
        fs::create_dir_all(&cliproxy_api).expect("create cli-proxy-api dir");
        let isolated_cliproxy = env.base_home.join("isolated-cliproxy");
        fs::create_dir_all(isolated_cliproxy.join("auths")).expect("create isolated auth dir");
        unsafe {
            std::env::set_var("CLIPROXY_API_HOME", &cliproxy_api);
            std::env::set_var("CLIPROXY_HOME", &isolated_cliproxy);
            std::env::set_var("CLIPROXY_AUTH_HOME", &isolated_cliproxy);
            std::env::set_var("CLIPROXY_REPO_HOME", &isolated_cliproxy);
            std::env::set_var("CLIPROXY_STATE_HOME", &isolated_cliproxy);
        }

        let first_token = fake_jwt(&json!({
            "email": "pweter.aideco@gmail.com",
            "https://api.openai.com/auth": {
                "chatgpt_plan_type": "team",
                "chatgpt_user_id": "user-pweter",
                "user_id": "user-pweter",
                "organizations": [
                    {"id": "org-personal-one", "title": "Personal", "is_default": true, "role": "owner"}
                ]
            }
        }));
        let second_token = fake_jwt(&json!({
            "email": "truongnamphong2025@gmail.com",
            "https://api.openai.com/auth": {
                "chatgpt_plan_type": "team",
                "chatgpt_user_id": "user-truong",
                "user_id": "user-truong",
                "organizations": [
                    {"id": "org-personal-two", "title": "Personal", "is_default": true, "role": "owner"}
                ]
            }
        }));
        write_cliproxy_export(
            &cliproxy_api.join("codex-pweter-team.json"),
            &json!({
                "email": "pweter.aideco@gmail.com",
                "account_id": "acct-shared",
                "access_token": "access-one",
                "refresh_token": "refresh-one",
                "id_token": first_token
            }),
        );
        write_cliproxy_export(
            &cliproxy_api.join("codex-truong-team.json"),
            &json!({
                "email": "truongnamphong2025@gmail.com",
                "account_id": "acct-shared",
                "access_token": "access-two",
                "refresh_token": "refresh-two",
                "id_token": second_token
            }),
        );

        maybe_auto_import_cliproxy(
            &env,
            Some(&Commands::List {
                json: false,
                all: false,
            }),
        )
        .expect("auto import succeeds");

        let visible = resolved_account_metas(&env).expect("resolved accounts");
        let rendered = visible
            .iter()
            .map(|row| rendered_display_name(&row.account, &row.metadata, &visible))
            .collect::<Vec<_>>();
        let identities = visible
            .iter()
            .map(|row| metadata_identity_key(&row.metadata))
            .collect::<std::collections::BTreeSet<_>>();

        assert_eq!(identities.len(), 2);
        assert!(rendered.iter().any(|value| value.contains("pweter")));
        assert!(
            rendered
                .iter()
                .any(|value| value.contains("truongnamphong2025"))
        );
        unsafe {
            std::env::remove_var("CLIPROXY_API_HOME");
            std::env::remove_var("CLIPROXY_HOME");
            std::env::remove_var("CLIPROXY_AUTH_HOME");
            std::env::remove_var("CLIPROXY_REPO_HOME");
            std::env::remove_var("CLIPROXY_STATE_HOME");
        }
    }

    #[test]
    fn auto_import_cliproxy_brings_new_account_into_cdx() {
        let _guard = env_lock();
        let env = test_env("cliproxy-auto-import");
        let cliproxy = env.base_home.join("cli-proxy-plus").join("auths");
        fs::create_dir_all(env.base_home.join("cli-proxy-plus")).expect("create cliproxy root");
        fs::write(
            env.base_home.join("cli-proxy-plus").join("codex-usage"),
            "#!/bin/sh\n",
        )
        .expect("write codex-usage");
        write_cliproxy_export(
            &cliproxy.join("codex-auto.json"),
            &json!({
                "type": "codex",
                "provider": "codex",
                "source": "cdx",
                "source_account": "auto-foreign-account",
                "email": "auto@example.com",
                "label": "auto@example.com",
                "account_id": "acct-auto",
                "auth_mode": "chatgpt",
                "last_refresh": "2026-04-03T00:00:00Z",
                "access_token": "access",
                "refresh_token": "refresh",
                "id_token": "header.payload.sig",
                "lane_key": "plus",
                "last_known_plan_type": "plus"
            }),
        );

        unsafe {
            std::env::set_var("CLIPROXY_HOME", env.base_home.join("cli-proxy-plus"));
        }
        maybe_auto_import_cliproxy(
            &env,
            Some(&Commands::List {
                json: false,
                all: false,
            }),
        )
        .expect("auto import succeeds");
        unsafe {
            std::env::remove_var("CLIPROXY_HOME");
        }

        assert!(env.auth_file("auto-foreign-account").exists());
        assert!(
            list_accounts(&env)
                .expect("list accounts")
                .contains(&"auto-foreign-account".to_string())
        );
    }

    #[test]
    fn login_command_does_not_trigger_cliproxy_auto_import() {
        let _guard = env_lock();
        let env = test_env("cliproxy-login-no-auto-import");
        let cliproxy = env.base_home.join("cli-proxy-plus").join("auths");
        fs::create_dir_all(env.base_home.join("cli-proxy-plus")).expect("create cliproxy root");
        fs::write(
            env.base_home.join("cli-proxy-plus").join("codex-usage"),
            "#!/bin/sh\n",
        )
        .expect("write codex-usage");
        write_cliproxy_export(
            &cliproxy.join("codex-auto.json"),
            &json!({
                "type": "codex",
                "provider": "codex",
                "source": "cdx",
                "source_account": "auto-foreign-account",
                "email": "auto@example.com",
                "label": "auto@example.com",
                "account_id": "acct-auto",
                "auth_mode": "chatgpt",
                "last_refresh": "2026-04-03T00:00:00Z",
                "access_token": "access",
                "refresh_token": "refresh",
                "id_token": "header.payload.sig",
                "lane_key": "plus",
                "last_known_plan_type": "plus"
            }),
        );

        unsafe {
            std::env::set_var("CLIPROXY_HOME", env.base_home.join("cli-proxy-plus"));
        }
        maybe_auto_import_cliproxy(
            &env,
            Some(&Commands::Login {
                browser: true,
                device: false,
                account: None,
            }),
        )
        .expect("login path skips auto import");
        unsafe {
            std::env::remove_var("CLIPROXY_HOME");
        }

        assert!(!env.auth_file("auto-foreign-account").exists());
        assert!(
            !list_accounts(&env)
                .expect("list accounts")
                .contains(&"auto-foreign-account".to_string())
        );
    }

    #[test]
    fn auto_import_cliproxy_materializes_same_identity_team_lane_from_export() {
        let _guard = env_lock();
        let env = test_env("cliproxy-auto-import-lane-export");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "email:demo@example.com",
                "lane_key": "plus",
                "last_known_plan_type": "plus",
                "entitlements": [
                    {"entitlement_key": "plus", "lane_key": "plus", "last_known_plan_type": "plus"},
                    {"entitlement_key": "business", "lane_key": "business", "last_known_plan_type": "business"}
                ]
            }),
        );

        let cliproxy_root = env.base_home.join("cli-proxy-plus");
        let cliproxy = cliproxy_root.join("auths");
        fs::create_dir_all(&cliproxy).expect("create cliproxy auth dir");
        fs::write(cliproxy_root.join("codex-usage"), "#!/bin/sh\n").expect("write codex-usage");
        write_cliproxy_export(
            &cliproxy.join("codex-demo.json"),
            &json!({
                "type": "codex",
                "provider": "codex",
                "source": "cdx",
                "source_account": "demo",
                "email": "demo@example.com",
                "label": "demo@example.com",
                "account_id": "acct-team",
                "auth_mode": "chatgpt",
                "access_token": "access-team",
                "refresh_token": "refresh-team",
                "id_token": "header.payload.sig",
                "lane_key": "team",
                "last_known_plan_type": "team"
            }),
        );

        unsafe {
            std::env::set_var("CLIPROXY_HOME", &cliproxy_root);
        }
        maybe_auto_import_cliproxy(
            &env,
            Some(&Commands::List {
                json: false,
                all: false,
            }),
        )
        .expect("auto import succeeds");
        unsafe {
            std::env::remove_var("CLIPROXY_HOME");
        }

        let accounts = list_accounts(&env).expect("list accounts");
        let labels = accounts
            .iter()
            .map(|account| display_name(&env, account).expect("display name"))
            .collect::<Vec<_>>();
        assert!(
            labels.iter().any(|label| label == "demo [plus]"),
            "expected plus lane, got {labels:?}"
        );
        assert!(
            labels.iter().any(|label| label == "demo [team]"),
            "expected team lane, got {labels:?}"
        );

        let state = build_picker_state(&env).expect("picker state");
        let picker_labels = state
            .rows
            .iter()
            .map(|row| row.acct.clone())
            .collect::<Vec<_>>();
        assert!(
            picker_labels.iter().any(|label| label == "demo [plus]"),
            "expected picker plus lane, got {picker_labels:?}"
        );
        assert!(
            picker_labels.iter().any(|label| label == "demo [team]"),
            "expected picker team lane, got {picker_labels:?}"
        );
        assert!(
            state.rows.iter().all(|row| !row.tag.contains("dup")),
            "multilane rows should not be tagged as dup: {:?}",
            state
                .rows
                .iter()
                .map(|row| (&row.acct, &row.tag))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn auto_import_cliproxy_materializes_snapshot_lane_root() {
        let _guard = env_lock();
        let env = test_env("cliproxy-auto-import-lane-snapshot");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "email:demo@example.com",
                "lane_key": "plus",
                "last_known_plan_type": "plus",
                "entitlements": [
                    {"entitlement_key": "plus", "lane_key": "plus", "last_known_plan_type": "plus"},
                    {"entitlement_key": "business", "lane_key": "business", "last_known_plan_type": "business"}
                ]
            }),
        );

        let cliproxy_root = env.base_home.join("cli-proxy-plus");
        let cliproxy = cliproxy_root
            .join("auths")
            .join("codex-snapshots")
            .join("demo");
        fs::create_dir_all(&cliproxy).expect("create snapshot dir");
        fs::write(cliproxy_root.join("codex-usage"), "#!/bin/sh\n").expect("write codex-usage");
        write_cliproxy_export(
            &cliproxy.join("team-snapshot.json"),
            &json!({
                "type": "codex",
                "provider": "codex",
                "source": "codex_snapshot",
                "source_account": "demo",
                "email": "demo@example.com",
                "label": "demo@example.com",
                "account_id": "acct-team",
                "auth_mode": "chatgpt",
                "access_token": "access-team",
                "refresh_token": "refresh-team",
                "token_plan_hint": "team",
                "captured_at": "2026-04-04T00:00:00Z"
            }),
        );

        unsafe {
            std::env::set_var("CLIPROXY_HOME", &cliproxy_root);
        }
        maybe_auto_import_cliproxy(
            &env,
            Some(&Commands::List {
                json: false,
                all: false,
            }),
        )
        .expect("auto import succeeds");
        unsafe {
            std::env::remove_var("CLIPROXY_HOME");
        }

        let accounts = list_accounts(&env).expect("list accounts");
        let labels = accounts
            .iter()
            .map(|account| display_name(&env, account).expect("display name"))
            .collect::<Vec<_>>();
        assert!(
            labels.iter().any(|label| label == "demo [team]"),
            "expected snapshot team lane, got {labels:?}"
        );
    }

    #[test]
    fn auto_import_cliproxy_skips_lane_shadow_for_free_or_unknown_canonical_lane() {
        let _guard = env_lock();
        let env = test_env("cliproxy-auto-import-skip-free-lane-shadow");
        write_test_account(
            &env,
            "free-demo",
            &json!({
                "label": "free-demo",
                "email": "free@example.com",
                "account_id": "acct-free",
                "identity_key": "account:acct-free",
                "lane_key": "free",
                "last_known_plan_type": "free",
                "route_blocked_reason": "free_plan",
                "entitlements": [
                    {"entitlement_key": "plus", "lane_key": "plus", "last_known_plan_type": "plus"},
                    {"entitlement_key": "free", "lane_key": "free", "last_known_plan_type": "free"}
                ]
            }),
        );
        write_test_account(
            &env,
            "unknown-demo",
            &json!({
                "label": "unknown-demo",
                "email": "unknown@example.com",
                "account_id": "acct-unknown",
                "identity_key": "account:acct-unknown",
                "lane_key": "unknown",
                "last_known_plan_type": "",
                "entitlements": [
                    {"entitlement_key": "plus", "lane_key": "plus", "last_known_plan_type": "plus"},
                    {"entitlement_key": "free", "lane_key": "free", "last_known_plan_type": "free"}
                ]
            }),
        );

        let cliproxy_root = env.base_home.join("cli-proxy-plus");
        let cliproxy = cliproxy_root.join("auths");
        fs::create_dir_all(&cliproxy).expect("create cliproxy auth dir");
        fs::write(cliproxy_root.join("codex-usage"), "#!/bin/sh\n").expect("write codex-usage");
        write_cliproxy_export(
            &cliproxy.join("codex-free-demo.json"),
            &json!({
                "type": "codex",
                "provider": "codex",
                "source": "cdx",
                "source_account": "free-demo",
                "email": "free@example.com",
                "label": "free@example.com",
                "account_id": "acct-free",
                "auth_mode": "chatgpt",
                "access_token": "access-free",
                "refresh_token": "refresh-free",
                "id_token": "header.payload.sig",
                "lane_key": "plus",
                "last_known_plan_type": "plus"
            }),
        );
        write_cliproxy_export(
            &cliproxy.join("codex-unknown-demo.json"),
            &json!({
                "type": "codex",
                "provider": "codex",
                "source": "cdx",
                "source_account": "unknown-demo",
                "email": "unknown@example.com",
                "label": "unknown@example.com",
                "account_id": "acct-unknown",
                "auth_mode": "chatgpt",
                "access_token": "access-unknown",
                "refresh_token": "refresh-unknown",
                "id_token": "header.payload.sig",
                "lane_key": "plus",
                "last_known_plan_type": "plus"
            }),
        );

        unsafe {
            std::env::set_var("CLIPROXY_HOME", &cliproxy_root);
        }
        maybe_auto_import_cliproxy(
            &env,
            Some(&Commands::List {
                json: false,
                all: false,
            }),
        )
        .expect("auto import succeeds");
        unsafe {
            std::env::remove_var("CLIPROXY_HOME");
        }

        let accounts = list_accounts(&env).expect("list accounts");
        assert!(
            !accounts.iter().any(|account| account == "free-demo--plus"),
            "free canonical should not spawn lane shadow: {accounts:?}"
        );
        assert!(
            !accounts
                .iter()
                .any(|account| account == "unknown-demo--plus"),
            "unknown canonical should not spawn lane shadow: {accounts:?}"
        );
    }

    #[test]
    fn app_server_usage_counts_managed_connections_and_raw_instances_separately() {
        let env = test_env("app-server-usage-report");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );

        write_instance(
            &instance_path(&env.base_home, "demo-listener"),
            &AppServerInstanceLedger {
                version: 1,
                source: "app_server".to_string(),
                instance_id: "demo-listener".to_string(),
                managed: true,
                transport: "ws".to_string(),
                coverage: "listener".to_string(),
                pid: None,
                source_account: "demo".to_string(),
                label: "demo".to_string(),
                ..AppServerInstanceLedger::default()
            },
        )
        .expect("write listener ledger");
        write_instance(
            &instance_path(&env.base_home, "demo-listener-conn-1"),
            &AppServerInstanceLedger {
                version: 1,
                source: "app_server".to_string(),
                instance_id: "demo-listener-conn-1".to_string(),
                managed: true,
                transport: "ws".to_string(),
                coverage: "telemetry".to_string(),
                pid: None,
                source_account: "demo".to_string(),
                label: "demo".to_string(),
                turn_count: 3,
                total_tokens: 42,
                ..AppServerInstanceLedger::default()
            },
        )
        .expect("write connection ledger");

        let report = build_app_server_usage_report(&env, true, true, false, false, &[])
            .expect("usage report");
        assert_eq!(report.accounts.len(), 1);
        assert_eq!(report.accounts[0].managed_listener_count, 1);
        assert_eq!(report.accounts[0].managed_live_socket_count, 1);
        assert_eq!(report.accounts[0].managed_instance_count, 1);
        assert_eq!(report.accounts[0].managed_turn_count, 3);
        assert_eq!(report.summary.total_live_sockets, 1);
    }

    #[test]
    fn account_records_include_app_server_summary_fields() {
        let env = test_env("account-records-app-server");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );
        write_instance(
            &instance_path(&env.base_home, "demo-stdio"),
            &AppServerInstanceLedger {
                version: 1,
                source: "app_server".to_string(),
                instance_id: "demo-stdio".to_string(),
                managed: true,
                transport: "stdio".to_string(),
                coverage: "telemetry".to_string(),
                pid: None,
                source_account: "demo".to_string(),
                label: "demo".to_string(),
                ..AppServerInstanceLedger::default()
            },
        )
        .expect("write stdio ledger");

        let rows = account_records(&env).expect("account records");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].app_server_managed_instances, 1);
        assert_eq!(rows[0].app_server_stdio_instances, 1);
        assert_eq!(rows[0].app_server_summary, "app:1");
    }

    #[test]
    fn account_records_prefer_cached_probe_plan_type_over_stale_metadata() {
        let _guard = env_lock();
        let env = test_env("account-records-probe-plan-type");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus",
                "last_known_plan_type": "plus"
            }),
        );
        write_probe(
            &probe_path(&env.base_home, "demo"),
            &AppServerProbeRecord {
                fetched_at: now_rfc3339(),
                account_id: "demo".to_string(),
                account: Some(AppServerAccountSnapshot {
                    plan_type: Some("team".to_string()),
                    ..AppServerAccountSnapshot::default()
                }),
                rate_limits: Some(AppServerRateLimitSnapshot {
                    plan_type: Some("team".to_string()),
                    primary: Some(AppServerRateWindow {
                        remaining_percent: Some(100),
                        ..AppServerRateWindow::default()
                    }),
                    secondary: Some(AppServerRateWindow {
                        remaining_percent: Some(19),
                        ..AppServerRateWindow::default()
                    }),
                    ..AppServerRateLimitSnapshot::default()
                }),
                ..AppServerProbeRecord::default()
            },
        )
        .expect("write probe");

        let rows = account_records(&env).expect("account records");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].last_known_plan_type, "team");
        assert_eq!(rows[0].quota_5h, "100%");
        assert_eq!(rows[0].quota_7d, "19%");
    }

    #[test]
    fn update_metadata_from_probe_inherits_plus_scope_from_imported_sibling() {
        let _guard = env_lock();
        let env = test_env("probe-inherits-plus-scope");
        write_test_account(
            &env,
            "vikione88-at-gmail-dot-com",
            &json!({
                "label": "vikione88@gmail.com",
                "email": "vikione88@gmail.com",
                "auth_source": "cliproxy_import",
                "imported_from": "cli-proxy-plus",
                "identity_key": "user:user-Z3ZY",
                "workspace_key": "org:org-HliE",
                "workspace_title": "Personal",
                "lane_key": "plus",
                "last_known_plan_type": "plus"
            }),
        );
        write_test_account(
            &env,
            "vikione88-at-gmail-dot-com-2",
            &json!({
                "label": "vikione",
                "email": "vikione88@gmail.com",
                "auth_source": "fresh_login",
                "identity_key": "email:vikione88@gmail.com",
                "lane_key": "plus",
                "last_known_plan_type": "plus"
            }),
        );

        let existing = read_metadata(&env.metadata_file("vikione88-at-gmail-dot-com-2"));
        let probe = AppServerProbeRecord {
            fetched_at: "2026-04-08T10:00:00Z".to_string(),
            account: Some(AppServerAccountSnapshot {
                email: Some("vikione88@gmail.com".to_string()),
                plan_type: Some("plus".to_string()),
                ..AppServerAccountSnapshot::default()
            }),
            ..AppServerProbeRecord::default()
        };

        update_metadata_from_probe(&env, "vikione88-at-gmail-dot-com-2", &existing, &probe)
            .expect("update metadata");

        let updated = read_metadata(&env.metadata_file("vikione88-at-gmail-dot-com-2"));
        assert_eq!(updated.auth_source, "fresh_login");
        assert_eq!(updated.identity_key, "user:user-Z3ZY");
        assert_eq!(updated.workspace_key, "org:org-HliE");
        assert_eq!(updated.workspace_title, "Personal");
    }

    #[test]
    fn account_records_include_recent_activity_fields() {
        let _guard = env_lock();
        let env = test_env("account-records-recent-activity");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );
        fs::create_dir_all(env.global_cache_dir.as_path()).expect("create cache dir");
        fs::write(
            env.global_cache_dir.join("cdx-v2-activity.json"),
            json!({
                "events": [
                    {"account": "demo", "at_unix": Utc::now().timestamp()},
                    {"account": "demo", "at_unix": Utc::now().timestamp()},
                ]
            })
            .to_string(),
        )
        .expect("write activity ledger");
        unsafe {
            std::env::set_var("CODEX_BASE_HOME", &env.base_home);
            std::env::set_var("CODEX_ACCOUNT_ROOT", &env.root);
            std::env::set_var("CLIPROXY_STATE_HOME", env.base_home.join("cli-proxy-plus"));
        }

        let rows = account_records(&env).expect("account records");

        unsafe {
            std::env::remove_var("CODEX_BASE_HOME");
            std::env::remove_var("CODEX_ACCOUNT_ROOT");
            std::env::remove_var("CLIPROXY_STATE_HOME");
        }

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].recent_hot_activity, 2);
        assert_eq!(rows[0].recent_warm_activity, 2);
        assert_eq!(rows[0].recent_activity_summary, "recent hot:2 warm:2");
    }

    #[test]
    fn account_records_include_session_pressure_fields() {
        let _guard = env_lock();
        let env = test_env("account-records-session-pressure");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );
        if let Some(parent) = env.global_session_index_file.parent() {
            fs::create_dir_all(parent).expect("create session index dir");
        }
        fs::write(
            &env.global_session_index_file,
            format!(
                "{}\n{}\n",
                json!({
                    "id": "11111111-1111-1111-1111-111111111111",
                    "thread_name": "alpha",
                    "updated_at": Utc::now().to_rfc3339(),
                }),
                json!({
                    "id": "22222222-2222-2222-2222-222222222222",
                    "thread_name": "beta",
                    "updated_at": (Utc::now() - chrono::TimeDelta::minutes(45)).to_rfc3339(),
                })
            ),
        )
        .expect("write session index");
        fs::create_dir_all(env.global_cache_dir.as_path()).expect("create cache dir");
        fs::write(
            env.global_cache_dir.join("cdx-v2-session-pins.json"),
            json!({
                "11111111-1111-1111-1111-111111111111": {
                    "account": "demo",
                    "updated_at": Utc::now().to_rfc3339(),
                },
                "22222222-2222-2222-2222-222222222222": {
                    "account": "demo",
                    "updated_at": Utc::now().to_rfc3339(),
                }
            })
            .to_string(),
        )
        .expect("write session pins");
        unsafe {
            std::env::set_var("CODEX_BASE_HOME", &env.base_home);
            std::env::set_var("CODEX_ACCOUNT_ROOT", &env.root);
            std::env::set_var("CLIPROXY_STATE_HOME", env.base_home.join("cli-proxy-plus"));
        }

        let rows = account_records(&env).expect("account records");

        unsafe {
            std::env::remove_var("CODEX_BASE_HOME");
            std::env::remove_var("CODEX_ACCOUNT_ROOT");
            std::env::remove_var("CLIPROXY_STATE_HOME");
        }

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].active_hot_sessions, 1);
        assert_eq!(rows[0].active_warm_sessions, 2);
        assert_eq!(rows[0].pinned_sessions, 2);
        assert_eq!(
            rows[0].session_pressure_summary,
            "sessions live:1 warm:2 pins:2"
        );
    }

    #[test]
    fn account_records_include_live_process_fields() {
        let _guard = env_lock();
        let env = test_env("account-records-live-process");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );
        fs::create_dir_all(env.global_cache_dir.as_path()).expect("create cache dir");
        fs::write(
            env.global_cache_dir.join("cdx-v2-processes.json"),
            json!({
                "entries": [
                    {"account": "demo", "pid": std::process::id(), "started_at": Utc::now().timestamp()}
                ]
            })
            .to_string(),
        )
        .expect("write process ledger");
        unsafe {
            std::env::set_var("CODEX_BASE_HOME", &env.base_home);
            std::env::set_var("CODEX_ACCOUNT_ROOT", &env.root);
            std::env::set_var("CLIPROXY_STATE_HOME", env.base_home.join("cli-proxy-plus"));
        }

        let rows = account_records(&env).expect("account records");

        unsafe {
            std::env::remove_var("CODEX_BASE_HOME");
            std::env::remove_var("CODEX_ACCOUNT_ROOT");
            std::env::remove_var("CLIPROXY_STATE_HOME");
        }

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].live_codex_processes, 1);
        assert_eq!(rows[0].process_pressure_summary, "codex-live:1");
        assert_eq!(rows[0].combined_pressure_score, 10_000);
        assert_eq!(rows[0].combined_pressure_summary, "pressure 10000 cdx:1");
    }

    #[test]
    fn account_records_include_routing_score_fields() {
        let _guard = env_lock();
        let env = test_env("account-records-routing-score");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );
        fs::create_dir_all(env.global_cache_dir.as_path()).expect("create cache dir");
        save_routing_memory(
            &env,
            &RoutingMemory {
                accounts: std::collections::BTreeMap::from([(
                    "demo".to_string(),
                    RoutingAccountMemory {
                        launch_count: 3,
                        success_count: 2,
                        failure_count: 1,
                        trust_score_milli: 240,
                        last_selected_at: "2026-04-14T01:00:00Z".to_string(),
                        last_success_at: "2026-04-14T01:05:00Z".to_string(),
                        last_failure_at: "2026-04-14T01:10:00Z".to_string(),
                    },
                )]),
            },
        )
        .expect("save routing memory");
        fs::write(
            env.global_cache_dir.join("cdx-v2-processes.json"),
            json!({
                "entries": [
                    {"account": "demo", "pid": std::process::id(), "started_at": Utc::now().timestamp()}
                ]
            })
            .to_string(),
        )
        .expect("write process ledger");
        unsafe {
            std::env::set_var("CODEX_BASE_HOME", &env.base_home);
            std::env::set_var("CODEX_ACCOUNT_ROOT", &env.root);
            std::env::set_var("CLIPROXY_STATE_HOME", env.base_home.join("cli-proxy-plus"));
        }

        let rows = account_records(&env).expect("account records");

        unsafe {
            std::env::remove_var("CODEX_BASE_HOME");
            std::env::remove_var("CODEX_ACCOUNT_ROOT");
            std::env::remove_var("CLIPROXY_STATE_HOME");
        }

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].routing_learned_score, 240);
        assert_eq!(rows[0].routing_launch_count, 3);
        assert_eq!(rows[0].routing_success_count, 2);
        assert_eq!(rows[0].routing_failure_count, 1);
        assert_eq!(rows[0].routing_last_selected_at, "2026-04-14T01:00:00Z");
        assert_eq!(rows[0].routing_last_success_at, "2026-04-14T01:05:00Z");
        assert_eq!(rows[0].routing_last_failure_at, "2026-04-14T01:10:00Z");
        assert_eq!(rows[0].routing_live_pressure_score, -10000);
        assert!(
            rows[0].routing_score_summary.contains("learned:240"),
            "unexpected routing summary: {}",
            rows[0].routing_score_summary
        );
    }

    #[test]
    fn account_record_json_keeps_empty_routing_timestamps() {
        let row = test_account_record("demo");

        let value = serde_json::to_value(&row).expect("serialize row");

        assert_eq!(value["routing_last_selected_at"], "");
        assert_eq!(value["routing_last_success_at"], "");
        assert_eq!(value["routing_last_failure_at"], "");
    }

    #[test]
    fn account_records_hide_route_blocked_rows_by_default() {
        let _guard = env_lock();
        let env = test_env("account-records-hide-blocked");
        write_test_account(
            &env,
            "paid",
            &json!({
                "label": "paid",
                "email": "paid@example.com",
                "identity_key": "account:paid",
                "lane_key": "plus",
                "auth_source": "cliproxy_import"
            }),
        );
        write_test_account(
            &env,
            "freebie",
            &json!({
                "label": "freebie",
                "email": "free@example.com",
                "identity_key": "account:free",
                "lane_key": "free",
                "auth_source": "fresh_login",
                "route_blocked_reason": "free_plan"
            }),
        );

        let filtered = account_records(&env).expect("filtered account records");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].account, "paid");

        let all_rows = account_records_all(&env).expect("all account records");
        assert_eq!(all_rows.len(), 2);
    }

    #[test]
    fn account_records_keep_imported_rows_when_native_pool_is_large() {
        let _guard = env_lock();
        let env = test_env("account-records-keep-imported-when-native-large");
        write_test_account(
            &env,
            "imported",
            &json!({
                "label": "imported",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "plus",
                "auth_source": "cliproxy_import"
            }),
        );
        write_test_account(
            &env,
            "fresh-a",
            &json!({
                "label": "fresh-a",
                "email": "fresh-a@example.com",
                "identity_key": "account:fresh-a",
                "lane_key": "plus",
                "auth_source": "fresh_login"
            }),
        );
        write_test_account(
            &env,
            "fresh-b",
            &json!({
                "label": "fresh-b",
                "email": "fresh-b@example.com",
                "identity_key": "account:fresh-b",
                "lane_key": "plus",
                "auth_source": "native_login"
            }),
        );
        write_test_account(
            &env,
            "fresh-c",
            &json!({
                "label": "fresh-c",
                "email": "fresh-c@example.com",
                "identity_key": "account:fresh-c",
                "lane_key": "plus",
                "auth_source": "fresh_login"
            }),
        );

        let filtered = account_records(&env).expect("filtered account records");
        assert_eq!(filtered.len(), 4);
        assert!(filtered.iter().any(|row| row.account == "imported"));
        assert_eq!(filtered.len(), 4);

        let all_rows = account_records_all(&env).expect("all account records");
        assert_eq!(all_rows.len(), 4);
    }

    #[test]
    fn account_records_fall_back_to_imported_pool_when_native_pool_is_too_small() {
        let _guard = env_lock();
        let env = test_env("account-records-fallback-imported");
        write_test_account(
            &env,
            "imported",
            &json!({
                "label": "imported",
                "email": "imported@example.com",
                "identity_key": "account:imported",
                "lane_key": "plus",
                "auth_source": "cliproxy_import"
            }),
        );
        write_test_account(
            &env,
            "fresh-only",
            &json!({
                "label": "fresh-only",
                "email": "fresh-only@example.com",
                "identity_key": "account:fresh-only",
                "lane_key": "plus",
                "auth_source": "fresh_login"
            }),
        );

        let filtered = account_records(&env).expect("filtered account records");
        assert_eq!(filtered.len(), 2);
        assert!(filtered.iter().any(|row| row.account == "imported"));
        assert!(filtered.iter().any(|row| row.account == "fresh-only"));
    }

    #[test]
    fn account_records_all_ignores_proxy_only_rows() {
        let _guard = env_lock();
        let env = test_env("account-records-all-ignores-proxy-only");
        write_test_account(
            &env,
            "local-demo",
            &json!({
                "label": "local-demo",
                "email": "local@example.com",
                "identity_key": "user:local",
                "lane_key": "team",
                "auth_source": "fresh_login"
            }),
        );
        let snapshot_path = env
            .base_home
            .join("cli-proxy-plus")
            .join("logs")
            .join("codex-usage.latest.json");
        write_cliproxy_usage_snapshot(
            &snapshot_path,
            &json!({
                "snapshot_at": "2026-04-12T08:00:00+07:00",
                "accounts": [
                    {
                        "identity": "email:proxy@example.com",
                        "email": "proxy@example.com",
                        "label": "proxy-only",
                        "source_account": "proxy-only",
                        "planType": "plus",
                        "planTier": "plus",
                        "quota": {
                            "allowed": true,
                            "limit_reached": false,
                            "primary_window": {"remaining_percent": 90},
                            "secondary_window": {"remaining_percent": 80}
                        },
                        "alerts": []
                    }
                ]
            }),
        );

        unsafe {
            std::env::set_var("CLIPROXY_CODEX_USAGE_SNAPSHOT", &snapshot_path);
        }
        let rows = account_records_all(&env).expect("account records");
        unsafe {
            std::env::remove_var("CLIPROXY_CODEX_USAGE_SNAPSHOT");
        }

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].account, "local-demo");
    }

    #[test]
    fn account_records_all_keeps_physical_inventory_roots() {
        let _guard = env_lock();
        let env = test_env("account-records-all-physical-roots");
        write_test_account(
            &env,
            "demo-a",
            &json!({
                "label": "demo-a",
                "email": "demo@example.com",
                "identity_key": "user:demo",
                "lane_key": "team",
                "workspace_key": "org:personal",
                "workspace_title": "Personal",
                "auth_source": "fresh_login"
            }),
        );
        write_test_account(
            &env,
            "demo-b",
            &json!({
                "label": "demo-b",
                "email": "demo@example.com",
                "identity_key": "user:demo",
                "lane_key": "team",
                "workspace_key": "org:personal",
                "workspace_title": "Personal",
                "auth_source": "fresh_login"
            }),
        );

        let rows = account_records_all(&env).expect("account records");

        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|row| row.account == "demo-a"));
        assert!(rows.iter().any(|row| row.account == "demo-b"));
    }

    #[test]
    fn account_record_quota_rank_prefers_healthier_live_row() {
        let healthier = AccountRecord {
            account: "healthy".to_string(),
            label: "healthy".to_string(),
            email: "healthy@example.com".to_string(),
            auth_source: String::new(),
            identity_key: "email:healthy@example.com".to_string(),
            workspace_key: String::new(),
            workspace_title: String::new(),
            proven_lane: true,
            note: String::new(),
            favorite: false,
            active: false,
            touched: false,
            sessions: 0,
            last_session: String::new(),
            sessions_are_shared: true,
            last_known_plan_type: "team".to_string(),
            free_plan_since: String::new(),
            route_blocked_reason: String::new(),
            quota_state: "OK".to_string(),
            quota_5h: "100%".to_string(),
            quota_7d: "35%".to_string(),
            quota_5h_reset: String::new(),
            quota_7d_reset: String::new(),
            app_server_live_sockets: 0,
            app_server_listeners: 0,
            app_server_managed_instances: 0,
            app_server_stdio_instances: 0,
            app_server_ws_instances: 0,
            app_server_unmanaged_total: 0,
            app_server_summary: String::new(),
            recent_hot_activity: 0,
            recent_warm_activity: 0,
            recent_activity_summary: String::new(),
            active_hot_sessions: 0,
            active_warm_sessions: 0,
            pinned_sessions: 0,
            session_pressure_summary: String::new(),
            live_codex_processes: 0,
            process_pressure_summary: String::new(),
            combined_pressure_score: 0,
            combined_pressure_summary: String::new(),
            routing_learned_score: 0,
            routing_launch_count: 0,
            routing_success_count: 0,
            routing_failure_count: 0,
            routing_last_selected_at: String::new(),
            routing_last_success_at: String::new(),
            routing_last_failure_at: String::new(),
            routing_live_pressure_score: 0,
            routing_score_summary: String::new(),
        };
        let worse = AccountRecord {
            account: "worse".to_string(),
            label: "worse".to_string(),
            email: "worse@example.com".to_string(),
            auth_source: String::new(),
            identity_key: "email:worse@example.com".to_string(),
            workspace_key: String::new(),
            workspace_title: String::new(),
            proven_lane: true,
            note: String::new(),
            favorite: false,
            active: false,
            touched: false,
            sessions: 0,
            last_session: String::new(),
            sessions_are_shared: true,
            last_known_plan_type: "team".to_string(),
            free_plan_since: String::new(),
            route_blocked_reason: String::new(),
            quota_state: "STOP".to_string(),
            quota_5h: "0%".to_string(),
            quota_7d: "-".to_string(),
            quota_5h_reset: String::new(),
            quota_7d_reset: String::new(),
            app_server_live_sockets: 0,
            app_server_listeners: 0,
            app_server_managed_instances: 0,
            app_server_stdio_instances: 0,
            app_server_ws_instances: 0,
            app_server_unmanaged_total: 0,
            app_server_summary: String::new(),
            recent_hot_activity: 0,
            recent_warm_activity: 0,
            recent_activity_summary: String::new(),
            active_hot_sessions: 0,
            active_warm_sessions: 0,
            pinned_sessions: 0,
            session_pressure_summary: String::new(),
            live_codex_processes: 0,
            process_pressure_summary: String::new(),
            combined_pressure_score: 0,
            combined_pressure_summary: String::new(),
            routing_learned_score: 0,
            routing_launch_count: 0,
            routing_success_count: 0,
            routing_failure_count: 0,
            routing_last_selected_at: String::new(),
            routing_last_success_at: String::new(),
            routing_last_failure_at: String::new(),
            routing_live_pressure_score: 0,
            routing_score_summary: String::new(),
        };

        assert!(account_record_quota_rank(&healthier) > account_record_quota_rank(&worse));
    }

    #[test]
    fn metadata_lane_key_prefers_meaningful_entitlement_over_newer_unknown() {
        let meta = Metadata {
            label: "demo".to_string(),
            email: "demo@example.com".to_string(),
            account_id: String::new(),
            auth_source: String::new(),
            imported_from: String::new(),
            identity_key: "email:demo@example.com".to_string(),
            workspace_key: String::new(),
            workspace_title: String::new(),
            lane_key: "unknown".to_string(),
            lane_source: "quota_cache".to_string(),
            lane_last_confirmed_at: "2026-04-08T08:21:00Z".to_string(),
            entitlements: vec![
                MetadataEntitlement {
                    entitlement_key: "plus".to_string(),
                    lane_key: "plus".to_string(),
                    workspace_key: String::new(),
                    workspace_title: String::new(),
                    lane_source: "app_server".to_string(),
                    lane_last_confirmed_at: "2026-04-08T08:20:00Z".to_string(),
                    last_known_plan_type: "plus".to_string(),
                },
                MetadataEntitlement {
                    entitlement_key: "unknown".to_string(),
                    lane_key: "unknown".to_string(),
                    workspace_key: String::new(),
                    workspace_title: String::new(),
                    lane_source: "quota_cache".to_string(),
                    lane_last_confirmed_at: "2026-04-08T08:21:00Z".to_string(),
                    last_known_plan_type: String::new(),
                },
            ],
            last_known_plan_tier: "unknown".to_string(),
            note: String::new(),
            favorite: false,
            last_used_machine: String::new(),
            last_used_at: String::new(),
            last_known_plan_type: String::new(),
            last_plan_seen_at: String::new(),
            free_plan_since: String::new(),
            route_blocked_reason: String::new(),
        };

        assert_eq!(metadata_lane_key(&meta), "plus");
    }

    #[test]
    fn cached_quota_summary_does_not_downgrade_existing_lane_to_unknown() {
        let _guard = env_lock();
        let env = test_env("quota-cache-preserve-lane");
        let account = "demo";
        write_test_account(
            &env,
            account,
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "email:demo@example.com",
                "lane_key": "team",
                "lane_source": "app_server",
                "lane_last_confirmed_at": "2026-04-08T08:20:00Z",
                "last_known_plan_tier": "team",
                "last_known_plan_type": "team",
                "last_plan_seen_at": "2026-04-08T08:20:00Z",
                "entitlements": [{
                    "entitlement_key": "team",
                    "lane_key": "team",
                    "lane_source": "app_server",
                    "lane_last_confirmed_at": "2026-04-08T08:20:00Z",
                    "last_known_plan_type": "team"
                }]
            }),
        );

        let cache_path = env.base_home.join("usage-cache.json");
        fs::write(
            &cache_path,
            json!({
                "accounts": [{
                    "email": "demo@example.com",
                    "lane_key": "team",
                    "quota": {
                        "plan_type": "",
                        "primary_window": { "remaining_percent": 100 },
                        "secondary_window": { "remaining_percent": 35 }
                    }
                }]
            })
            .to_string(),
        )
        .expect("write cache");

        unsafe {
            std::env::set_var("CODEX_USAGE_CACHE_FILE", &cache_path);
            std::env::set_var("CODEX_BASE_HOME", &env.base_home);
            std::env::set_var("CODEX_ACCOUNT_ROOT", &env.root);
        }
        let summary = cached_quota_summary(&env, account)
            .expect("cached quota")
            .expect("summary");
        unsafe {
            std::env::remove_var("CODEX_USAGE_CACHE_FILE");
            std::env::remove_var("CODEX_BASE_HOME");
            std::env::remove_var("CODEX_ACCOUNT_ROOT");
        }

        assert_eq!(summary.five_remaining, 100);
        assert_eq!(summary.seven_remaining, 35);
        let updated = read_metadata(&env.metadata_file(account));
        assert_eq!(updated.lane_key, "team");
        assert_eq!(updated.last_known_plan_type, "team");
        assert_eq!(metadata_lane_key(&updated), "team");
    }

    #[test]
    fn proxy_local_match_rejects_same_account_when_plans_conflict() {
        let proxy = AccountRecord {
            account: "shared".to_string(),
            last_known_plan_type: "plus".to_string(),
            ..AccountRecord {
                label: "proxy".to_string(),
                email: "demo@example.com".to_string(),
                auth_source: String::new(),
                identity_key: String::new(),
                workspace_key: String::new(),
                workspace_title: String::new(),
                proven_lane: false,
                note: String::new(),
                favorite: false,
                active: false,
                touched: false,
                sessions: 0,
                last_session: String::new(),
                sessions_are_shared: true,
                free_plan_since: String::new(),
                route_blocked_reason: String::new(),
                quota_state: String::new(),
                quota_5h: String::new(),
                quota_7d: String::new(),
                quota_5h_reset: String::new(),
                quota_7d_reset: String::new(),
                app_server_live_sockets: 0,
                app_server_listeners: 0,
                app_server_managed_instances: 0,
                app_server_stdio_instances: 0,
                app_server_ws_instances: 0,
                app_server_unmanaged_total: 0,
                app_server_summary: String::new(),
                recent_hot_activity: 0,
                recent_warm_activity: 0,
                recent_activity_summary: String::new(),
                active_hot_sessions: 0,
                active_warm_sessions: 0,
                pinned_sessions: 0,
                session_pressure_summary: String::new(),
                live_codex_processes: 0,
                process_pressure_summary: String::new(),
                combined_pressure_score: 0,
                combined_pressure_summary: String::new(),
                routing_learned_score: 0,
                routing_launch_count: 0,
                routing_success_count: 0,
                routing_failure_count: 0,
                routing_last_selected_at: String::new(),
                routing_last_success_at: String::new(),
                routing_last_failure_at: String::new(),
                routing_live_pressure_score: 0,
                routing_score_summary: String::new(),
                last_known_plan_type: String::new(),
                account: String::new(),
            }
        };
        let local = AccountRecord {
            account: "shared".to_string(),
            last_known_plan_type: "team".to_string(),
            ..AccountRecord {
                label: "local".to_string(),
                email: "demo@example.com".to_string(),
                auth_source: String::new(),
                identity_key: String::new(),
                workspace_key: String::new(),
                workspace_title: String::new(),
                proven_lane: true,
                note: String::new(),
                favorite: false,
                active: false,
                touched: false,
                sessions: 0,
                last_session: String::new(),
                sessions_are_shared: true,
                free_plan_since: String::new(),
                route_blocked_reason: String::new(),
                quota_state: String::new(),
                quota_5h: String::new(),
                quota_7d: String::new(),
                quota_5h_reset: String::new(),
                quota_7d_reset: String::new(),
                app_server_live_sockets: 0,
                app_server_listeners: 0,
                app_server_managed_instances: 0,
                app_server_stdio_instances: 0,
                app_server_ws_instances: 0,
                app_server_unmanaged_total: 0,
                app_server_summary: String::new(),
                recent_hot_activity: 0,
                recent_warm_activity: 0,
                recent_activity_summary: String::new(),
                active_hot_sessions: 0,
                active_warm_sessions: 0,
                pinned_sessions: 0,
                session_pressure_summary: String::new(),
                live_codex_processes: 0,
                process_pressure_summary: String::new(),
                combined_pressure_score: 0,
                combined_pressure_summary: String::new(),
                routing_learned_score: 0,
                routing_launch_count: 0,
                routing_success_count: 0,
                routing_failure_count: 0,
                routing_last_selected_at: String::new(),
                routing_last_success_at: String::new(),
                routing_last_failure_at: String::new(),
                routing_live_pressure_score: 0,
                routing_score_summary: String::new(),
                last_known_plan_type: String::new(),
                account: String::new(),
            }
        };

        let proxy_matches_local = |proxy: &AccountRecord, local: &AccountRecord| {
            let proxy_plan = proxy.last_known_plan_type.trim().to_ascii_lowercase();
            let local_plan = local.last_known_plan_type.trim().to_ascii_lowercase();
            if proxy.account == local.account {
                if !proxy_plan.is_empty() && !local_plan.is_empty() && proxy_plan != local_plan {
                    return false;
                }
                return true;
            }
            let same_email = !proxy.email.is_empty()
                && !local.email.is_empty()
                && proxy.email.eq_ignore_ascii_case(&local.email);
            if !same_email {
                return false;
            }
            if !proxy_plan.is_empty() && !local_plan.is_empty() {
                proxy_plan == local_plan
            } else {
                true
            }
        };

        assert!(!proxy_matches_local(&proxy, &local));
    }

    #[test]
    fn plus_identity_collapse_prefers_scoped_proven_row() {
        let scoped = AccountRecord {
            account: "scoped".to_string(),
            label: "scoped".to_string(),
            email: "demo@example.com".to_string(),
            auth_source: String::new(),
            identity_key: "user:demo".to_string(),
            workspace_key: "org:personal".to_string(),
            workspace_title: "Personal".to_string(),
            proven_lane: true,
            note: "imported from cli-proxy-plus".to_string(),
            favorite: false,
            active: false,
            touched: false,
            sessions: 0,
            last_session: String::new(),
            sessions_are_shared: true,
            last_known_plan_type: "plus".to_string(),
            free_plan_since: String::new(),
            route_blocked_reason: String::new(),
            quota_state: "OK".to_string(),
            quota_5h: "100%".to_string(),
            quota_7d: "100%".to_string(),
            quota_5h_reset: String::new(),
            quota_7d_reset: String::new(),
            app_server_live_sockets: 0,
            app_server_listeners: 0,
            app_server_managed_instances: 0,
            app_server_stdio_instances: 0,
            app_server_ws_instances: 0,
            app_server_unmanaged_total: 0,
            app_server_summary: String::new(),
            recent_hot_activity: 0,
            recent_warm_activity: 0,
            recent_activity_summary: String::new(),
            active_hot_sessions: 0,
            active_warm_sessions: 0,
            pinned_sessions: 0,
            session_pressure_summary: String::new(),
            live_codex_processes: 0,
            process_pressure_summary: String::new(),
            combined_pressure_score: 0,
            combined_pressure_summary: String::new(),
            routing_learned_score: 0,
            routing_launch_count: 0,
            routing_success_count: 0,
            routing_failure_count: 0,
            routing_last_selected_at: String::new(),
            routing_last_success_at: String::new(),
            routing_last_failure_at: String::new(),
            routing_live_pressure_score: 0,
            routing_score_summary: String::new(),
        };
        let legacy = AccountRecord {
            account: "legacy".to_string(),
            label: "legacy".to_string(),
            email: "demo@example.com".to_string(),
            auth_source: String::new(),
            identity_key: "user:demo".to_string(),
            workspace_key: String::new(),
            workspace_title: String::new(),
            proven_lane: true,
            note: String::new(),
            favorite: false,
            active: false,
            touched: false,
            sessions: 0,
            last_session: String::new(),
            sessions_are_shared: true,
            last_known_plan_type: "plus".to_string(),
            free_plan_since: String::new(),
            route_blocked_reason: String::new(),
            quota_state: "OK".to_string(),
            quota_5h: "100%".to_string(),
            quota_7d: "31%".to_string(),
            quota_5h_reset: String::new(),
            quota_7d_reset: String::new(),
            app_server_live_sockets: 0,
            app_server_listeners: 0,
            app_server_managed_instances: 0,
            app_server_stdio_instances: 0,
            app_server_ws_instances: 0,
            app_server_unmanaged_total: 0,
            app_server_summary: String::new(),
            recent_hot_activity: 0,
            recent_warm_activity: 0,
            recent_activity_summary: String::new(),
            active_hot_sessions: 0,
            active_warm_sessions: 0,
            pinned_sessions: 0,
            session_pressure_summary: String::new(),
            live_codex_processes: 0,
            process_pressure_summary: String::new(),
            combined_pressure_score: 0,
            combined_pressure_summary: String::new(),
            routing_learned_score: 0,
            routing_launch_count: 0,
            routing_success_count: 0,
            routing_failure_count: 0,
            routing_last_selected_at: String::new(),
            routing_last_success_at: String::new(),
            routing_last_failure_at: String::new(),
            routing_live_pressure_score: 0,
            routing_score_summary: String::new(),
        };

        let winner = vec![legacy, scoped]
            .into_iter()
            .max_by(|left, right| {
                (
                    left.proven_lane,
                    !left.workspace_key.trim().is_empty(),
                    left.active,
                    left.touched,
                    left.favorite,
                    account_record_quota_rank(left),
                    left.note.contains("cli-proxy-plus"),
                    left.note == "proxy",
                    !left.route_blocked_reason.is_empty(),
                    std::cmp::Reverse(left.account.len()),
                    std::cmp::Reverse(left.account.as_str()),
                )
                    .cmp(&(
                        right.proven_lane,
                        !right.workspace_key.trim().is_empty(),
                        right.active,
                        right.touched,
                        right.favorite,
                        account_record_quota_rank(right),
                        right.note.contains("cli-proxy-plus"),
                        right.note == "proxy",
                        !right.route_blocked_reason.is_empty(),
                        std::cmp::Reverse(right.account.len()),
                        std::cmp::Reverse(right.account.as_str()),
                    ))
            })
            .expect("winner");

        assert_eq!(winner.account, "scoped");
    }

    #[test]
    fn plus_identity_collapse_prefers_local_row_over_proxy_shadow() {
        let local = AccountRecord {
            account: "local-plus".to_string(),
            label: "local plus".to_string(),
            email: "demo@example.com".to_string(),
            auth_source: String::new(),
            identity_key: "email:demo@example.com".to_string(),
            workspace_key: String::new(),
            workspace_title: String::new(),
            proven_lane: true,
            note: String::new(),
            favorite: false,
            active: false,
            touched: false,
            sessions: 0,
            last_session: String::new(),
            sessions_are_shared: true,
            last_known_plan_type: "plus".to_string(),
            free_plan_since: String::new(),
            route_blocked_reason: String::new(),
            quota_state: "OK".to_string(),
            quota_5h: "100%".to_string(),
            quota_7d: "19%".to_string(),
            quota_5h_reset: String::new(),
            quota_7d_reset: String::new(),
            app_server_live_sockets: 0,
            app_server_listeners: 0,
            app_server_managed_instances: 0,
            app_server_stdio_instances: 0,
            app_server_ws_instances: 0,
            app_server_unmanaged_total: 0,
            app_server_summary: String::new(),
            recent_hot_activity: 0,
            recent_warm_activity: 0,
            recent_activity_summary: String::new(),
            active_hot_sessions: 0,
            active_warm_sessions: 0,
            pinned_sessions: 0,
            session_pressure_summary: String::new(),
            live_codex_processes: 0,
            process_pressure_summary: String::new(),
            combined_pressure_score: 0,
            combined_pressure_summary: String::new(),
            routing_learned_score: 0,
            routing_launch_count: 0,
            routing_success_count: 0,
            routing_failure_count: 0,
            routing_last_selected_at: String::new(),
            routing_last_success_at: String::new(),
            routing_last_failure_at: String::new(),
            routing_live_pressure_score: 0,
            routing_score_summary: String::new(),
        };
        let proxy = AccountRecord {
            account: "team-lane".to_string(),
            label: "proxy plus".to_string(),
            email: "demo@example.com".to_string(),
            auth_source: String::new(),
            identity_key: "email:demo@example.com".to_string(),
            workspace_key: String::new(),
            workspace_title: String::new(),
            proven_lane: true,
            note: "proxy".to_string(),
            favorite: false,
            active: false,
            touched: false,
            sessions: 0,
            last_session: String::new(),
            sessions_are_shared: true,
            last_known_plan_type: "plus".to_string(),
            free_plan_since: String::new(),
            route_blocked_reason: String::new(),
            quota_state: "OK".to_string(),
            quota_5h: "100%".to_string(),
            quota_7d: "19%".to_string(),
            quota_5h_reset: String::new(),
            quota_7d_reset: String::new(),
            app_server_live_sockets: 0,
            app_server_listeners: 0,
            app_server_managed_instances: 0,
            app_server_stdio_instances: 0,
            app_server_ws_instances: 0,
            app_server_unmanaged_total: 0,
            app_server_summary: String::new(),
            recent_hot_activity: 0,
            recent_warm_activity: 0,
            recent_activity_summary: String::new(),
            active_hot_sessions: 0,
            active_warm_sessions: 0,
            pinned_sessions: 0,
            session_pressure_summary: String::new(),
            live_codex_processes: 0,
            process_pressure_summary: String::new(),
            combined_pressure_score: 0,
            combined_pressure_summary: String::new(),
            routing_learned_score: 0,
            routing_launch_count: 0,
            routing_success_count: 0,
            routing_failure_count: 0,
            routing_last_selected_at: String::new(),
            routing_last_success_at: String::new(),
            routing_last_failure_at: String::new(),
            routing_live_pressure_score: 0,
            routing_score_summary: String::new(),
        };

        let winner = vec![proxy, local]
            .into_iter()
            .max_by(|left, right| {
                (
                    left.proven_lane,
                    !left.workspace_key.trim().is_empty(),
                    left.active,
                    left.touched,
                    left.favorite,
                    account_record_quota_rank(left),
                    left.note != "proxy",
                    left.note.contains("cli-proxy-plus"),
                    !left.route_blocked_reason.is_empty(),
                    std::cmp::Reverse(left.account.len()),
                    std::cmp::Reverse(left.account.as_str()),
                )
                    .cmp(&(
                        right.proven_lane,
                        !right.workspace_key.trim().is_empty(),
                        right.active,
                        right.touched,
                        right.favorite,
                        account_record_quota_rank(right),
                        right.note != "proxy",
                        right.note.contains("cli-proxy-plus"),
                        !right.route_blocked_reason.is_empty(),
                        std::cmp::Reverse(right.account.len()),
                        std::cmp::Reverse(right.account.as_str()),
                    ))
            })
            .expect("winner");

        assert_eq!(winner.account, "local-plus");
    }

    #[test]
    fn account_records_include_quota_reset_fields_from_live_probe() {
        let _guard = env_lock();
        let env = test_env("account-records-quota-resets");
        write_test_account(
            &env,
            "demo",
            &json!({
                "label": "demo",
                "email": "demo@example.com",
                "identity_key": "account:demo",
                "lane_key": "team"
            }),
        );
        write_probe(
            &probe_path(&env.base_home, "demo"),
            &AppServerProbeRecord {
                fetched_at: now_rfc3339(),
                account_id: "demo".to_string(),
                account: Some(AppServerAccountSnapshot {
                    plan_type: Some("team".to_string()),
                    ..AppServerAccountSnapshot::default()
                }),
                rate_limits: Some(AppServerRateLimitSnapshot {
                    plan_type: Some("team".to_string()),
                    primary: Some(AppServerRateWindow {
                        remaining_percent: Some(100),
                        resets_at: Some("2026-04-09T20:00:00Z".to_string()),
                        ..AppServerRateWindow::default()
                    }),
                    secondary: Some(AppServerRateWindow {
                        remaining_percent: Some(19),
                        resets_at: Some("2026-04-13T08:30:00Z".to_string()),
                        ..AppServerRateWindow::default()
                    }),
                    ..AppServerRateLimitSnapshot::default()
                }),
                ..AppServerProbeRecord::default()
            },
        )
        .expect("write probe");

        let rows = account_records(&env).expect("account records");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].quota_5h, "100%");
        assert_eq!(rows[0].quota_7d, "19%");
        assert_eq!(rows[0].quota_5h_reset, "2026-04-09T20:00:00Z");
        assert_eq!(rows[0].quota_7d_reset, "2026-04-13T08:30:00Z");
    }

    #[test]
    fn collapse_account_record_duplicates_prefers_proven_local_row() {
        let imported = AccountRecord {
            account: "demo".to_string(),
            label: "demo [plus]".to_string(),
            email: "demo@example.com".to_string(),
            auth_source: "cliproxy_import".to_string(),
            workspace_key: "org:personal".to_string(),
            workspace_title: "Personal".to_string(),
            note: "proxy".to_string(),
            last_known_plan_type: "plus".to_string(),
            quota_state: "STOP".to_string(),
            ..test_account_record("demo")
        };
        let local = AccountRecord {
            account: "demo".to_string(),
            label: "demo".to_string(),
            email: "demo@example.com".to_string(),
            auth_source: "fresh_login".to_string(),
            workspace_key: "org:personal".to_string(),
            workspace_title: "Personal".to_string(),
            proven_lane: true,
            last_known_plan_type: "team".to_string(),
            quota_state: "OK".to_string(),
            ..test_account_record("demo")
        };

        let rows = collapse_duplicate_account_records(vec![imported, local]);

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].account, "demo");
        assert_eq!(rows[0].auth_source, "fresh_login");
        assert_eq!(rows[0].last_known_plan_type, "team");
    }

    #[test]
    fn collapse_account_record_duplicates_keeps_distinct_saved_accounts() {
        let plus = AccountRecord {
            account: "demo-plus".to_string(),
            label: "demo plus".to_string(),
            email: "demo@example.com".to_string(),
            auth_source: "cliproxy_import".to_string(),
            last_known_plan_type: "plus".to_string(),
            quota_state: "OK".to_string(),
            ..test_account_record("demo-plus")
        };
        let team = AccountRecord {
            account: "demo-team".to_string(),
            label: "demo team".to_string(),
            email: "demo@example.com".to_string(),
            auth_source: "fresh_login".to_string(),
            proven_lane: true,
            last_known_plan_type: "team".to_string(),
            quota_state: "OK".to_string(),
            ..test_account_record("demo-team")
        };

        let rows = collapse_duplicate_account_records(vec![plus, team]);

        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn render_combined_pressure_summary_merges_signals() {
        let row = AccountRecord {
            live_codex_processes: 1,
            active_hot_sessions: 1,
            active_warm_sessions: 2,
            pinned_sessions: 3,
            recent_hot_activity: 1,
            recent_warm_activity: 2,
            app_server_live_sockets: 1,
            app_server_listeners: 1,
            app_server_managed_instances: 2,
            ..AccountRecord {
                account: "demo".to_string(),
                label: "demo".to_string(),
                email: "demo@example.com".to_string(),
                auth_source: String::new(),
                identity_key: String::new(),
                workspace_key: String::new(),
                workspace_title: String::new(),
                proven_lane: true,
                note: String::new(),
                favorite: false,
                active: false,
                touched: false,
                sessions: 0,
                last_session: String::new(),
                sessions_are_shared: true,
                last_known_plan_type: String::new(),
                free_plan_since: String::new(),
                route_blocked_reason: String::new(),
                quota_state: String::new(),
                quota_5h: String::new(),
                quota_7d: String::new(),
                quota_5h_reset: String::new(),
                quota_7d_reset: String::new(),
                app_server_stdio_instances: 0,
                app_server_ws_instances: 0,
                app_server_unmanaged_total: 0,
                app_server_summary: String::new(),
                app_server_live_sockets: 0,
                app_server_listeners: 0,
                app_server_managed_instances: 0,
                recent_activity_summary: String::new(),
                recent_hot_activity: 0,
                recent_warm_activity: 0,
                active_hot_sessions: 0,
                active_warm_sessions: 0,
                pinned_sessions: 0,
                live_codex_processes: 0,
                session_pressure_summary: String::new(),
                process_pressure_summary: String::new(),
                combined_pressure_score: 0,
                combined_pressure_summary: String::new(),
                routing_learned_score: 0,
                routing_launch_count: 0,
                routing_success_count: 0,
                routing_failure_count: 0,
                routing_last_selected_at: String::new(),
                routing_last_success_at: String::new(),
                routing_last_failure_at: String::new(),
                routing_live_pressure_score: 0,
                routing_score_summary: String::new(),
            }
        };

        assert_eq!(combined_pressure_score(&row), 12_450);
        assert_eq!(
            render_combined_pressure_summary(&row),
            "pressure 12450 cdx:1 sess:1/2/3 recent:1/2 app:1/1/2"
        );
    }

    #[test]
    fn app_server_stdio_rewrite_strips_websocket_runtime_flags() {
        let args = vec![
            OsString::from("app-server"),
            OsString::from("--listen"),
            OsString::from("ws://127.0.0.1:4555"),
            OsString::from("--ws-auth"),
            OsString::from("capability-token"),
            OsString::from("--ws-token-file"),
            OsString::from("/tmp/token"),
            OsString::from("--analytics-default-enabled"),
        ];

        let rewritten = rewrite_app_server_args_for_stdio(&args);
        let rendered = rewritten
            .iter()
            .map(|value| value.to_string_lossy().to_string())
            .collect::<Vec<_>>();

        assert_eq!(
            rendered,
            vec![
                "app-server".to_string(),
                "--listen".to_string(),
                "stdio://".to_string(),
                "--analytics-default-enabled".to_string()
            ]
        );
    }

    #[test]
    fn websocket_bridge_config_requires_capability_token_even_on_loopback() {
        let args = vec![
            OsString::from("app-server"),
            OsString::from("--listen"),
            OsString::from("ws://127.0.0.1:4555"),
        ];

        let err = app_server_ws_bridge_config(&args).expect_err("missing auth should fail");
        assert!(
            err.to_string()
                .contains("requires --ws-auth capability-token"),
            "unexpected error: {err:#}"
        );
    }

    #[test]
    fn websocket_bridge_config_accepts_capability_token_on_loopback() {
        let token_dir = temp_test_dir("ws-capability-token");
        let token_file = token_dir.join("token.txt");
        fs::write(&token_file, "super-secret-token\n").expect("write token");
        let args = vec![
            OsString::from("app-server"),
            OsString::from("--listen"),
            OsString::from("ws://127.0.0.1:4555"),
            OsString::from("--ws-auth"),
            OsString::from("capability-token"),
            OsString::from("--ws-token-file"),
            token_file.clone().into_os_string(),
        ];

        let config = app_server_ws_bridge_config(&args)
            .expect("config")
            .expect("websocket config");

        assert_eq!(config.bind_target, "127.0.0.1:4555");
        assert!(matches!(
            config.auth,
            AppServerWsAuth::CapabilityToken { ref token } if token == "super-secret-token"
        ));
    }

    #[test]
    fn websocket_response_seeds_account_and_rate_limits() {
        let ledger = Arc::new(Mutex::new(AppServerInstanceLedger {
            version: 1,
            source: "app_server".to_string(),
            instance_id: "conn-test".to_string(),
            managed: true,
            transport: "ws".to_string(),
            coverage: "telemetry".to_string(),
            ..AppServerInstanceLedger::default()
        }));
        let mut pending = std::collections::BTreeMap::from([
            ("n:2".to_string(), "account/read".to_string()),
            ("n:3".to_string(), "account/rateLimits/read".to_string()),
        ]);

        let account_response = json!({
            "id": 2,
            "result": {
                "account": {
                    "type": "chatgpt",
                    "email": "demo@example.com",
                    "planType": "team"
                }
            }
        });
        let rate_limit_response = json!({
            "id": 3,
            "result": {
                "rateLimits": {
                    "limitId": "codex",
                    "planType": "team",
                    "primary": {
                        "usedPercent": 12,
                        "windowDurationMins": 300,
                        "resetsAt": 1775167629
                    }
                },
                "rateLimitsByLimitId": {
                    "codex": {
                        "limitId": "codex",
                        "planType": "team",
                        "primary": {
                            "usedPercent": 12,
                            "windowDurationMins": 300,
                            "resetsAt": 1775167629
                        }
                    }
                }
            }
        });

        assert_eq!(
            update_ledger_from_server_response(&ledger, &account_response, &mut pending),
            Some("account/read".to_string())
        );
        assert_eq!(
            update_ledger_from_server_response(&ledger, &rate_limit_response, &mut pending),
            Some("account/rateLimits/read".to_string())
        );

        let snapshot = ledger.lock().expect("ledger lock poisoned").clone();
        assert_eq!(
            snapshot
                .account
                .as_ref()
                .and_then(|account| account.email.as_deref()),
            Some("demo@example.com")
        );
        assert_eq!(
            snapshot
                .account
                .as_ref()
                .and_then(|account| account.plan_type.as_deref()),
            Some("team")
        );
        assert_eq!(
            snapshot
                .rate_limits
                .as_ref()
                .and_then(|limits| limits.plan_type.as_deref()),
            Some("team")
        );
        assert!(pending.is_empty());
    }
}
