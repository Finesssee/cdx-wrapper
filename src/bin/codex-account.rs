use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use cdx_wrapper::{
    ShellKind, codex_shell_init, default_base_home,
    runtime_health::{CleanupMode, RuntimeHealthReport},
};
use chrono::{DateTime, Local, Utc};
use clap::{CommandFactory, Parser, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sysinfo::{Pid, ProcessesToUpdate, System};

const SCRUBBED_PROVIDER_ENV_VARS: &[&str] = &[
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "OPENAI_API_BASE",
    "OPENAI_BASE_URI",
    "OPENAI_ORGANIZATION",
    "OPENAI_ORG_ID",
    "OPENAI_PROJECT",
];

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
    Install,
    Uninstall,
    List {
        #[arg(long)]
        json: bool,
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
        ssh: bool,
        #[arg(long)]
        device: bool,
        account: Option<String>,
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
    global_models_cache_file: PathBuf,
    global_version_file: PathBuf,
    global_personality_migration_file: PathBuf,
    global_history_file: PathBuf,
    global_session_index_file: PathBuf,
    global_state_sqlite_file: PathBuf,
    global_sessions_dir: PathBuf,
    global_skills_dir: PathBuf,
    global_memories_dir: PathBuf,
    global_rules_dir: PathBuf,
    global_vendor_imports_dir: PathBuf,
    global_log_dir: PathBuf,
    global_shell_snapshots_dir: PathBuf,
    global_sqlite_dir: PathBuf,
    global_cache_dir: PathBuf,
    global_tmp_dir: PathBuf,
    active_account_file: PathBuf,
    legacy_last_account_file: PathBuf,
    touched_account_file: PathBuf,
    session_pins_file: PathBuf,
}

#[derive(Clone, Debug, Default)]
struct Metadata {
    label: String,
    email: String,
    note: String,
    favorite: bool,
    last_used_machine: String,
    last_used_at: String,
    last_known_plan_type: String,
    last_plan_seen_at: String,
    free_plan_since: String,
    route_blocked_reason: String,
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
struct McpReportPayload {
    summary: McpSummary,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct McpSummary {
    #[serde(default)]
    accounts: Map<String, Value>,
}

#[derive(Clone, Debug, Default)]
struct AuthIdentity {
    email: String,
    name: String,
    plan: String,
    account_id: String,
}

#[derive(Clone, Debug)]
struct LoginOptions<'a> {
    login_flag: Option<&'a str>,
    login_mode: &'a str,
}

#[derive(Clone, Debug)]
struct SessionRow {
    session_id: String,
    title: String,
    cwd: String,
    modified_at: i64,
}

#[derive(Clone, Debug, Serialize)]
struct AccountRecord {
    account: String,
    label: String,
    email: String,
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
    match cli.command {
        Some(Commands::ShellInit { shell }) => {
            let shell = ShellKind::parse(&shell)?;
            print!("{}", codex_shell_init(shell));
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Install) => {
            install(&env)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Uninstall) => {
            uninstall(&env)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::List { json }) => {
            if json {
                let rows = account_records(&env)?;
                println!("{}", serde_json::to_string_pretty(&rows)?);
            } else {
                print_account_list(&env)?;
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
        Some(Commands::Panel) => run_panel(&env),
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
        Some(Commands::Pick { args }) => {
            let account = pick_account(&env)?;
            run_codex_command(&env, &account, None, true, &args)
        }
        Some(Commands::RepickResume { args }) => run_repick_resume(&env, args),
        Some(Commands::SmartResume { args }) => run_smart_resume(&env, args),
        Some(Commands::Resume { account, args }) => run_resume(&env, &account, args),
        Some(Commands::Sessions { account }) => run_sessions(&env, account.as_deref()),
        Some(Commands::Login {
            browser,
            ssh,
            device,
            account,
        }) => run_login(&env, account.as_deref(), browser, ssh, device),
        Some(Commands::Shell { account }) => run_shell(&env, &account),
        Some(Commands::Clone { account, new_label }) => {
            clone_account(&env, &account, &new_label)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Export { scope, archive }) => {
            export_accounts(&env, &scope, archive.as_deref())?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Import { force, archive }) => {
            import_accounts(&env, &archive, force)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Remove { force, account }) => {
            remove_account(&env, &account, force)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Logout { force, account }) => run_logout(&env, &account, force),
        Some(Commands::External(args)) => {
            if let Some(first) = args.first() {
                let first = first.to_string_lossy().to_string();
                if !first.starts_with('-') && resolve_account(&env, &first).is_ok() {
                    return run_codex_command(&env, &first, None, true, &args[1..]);
                }
            }
            bail!("unknown command or account")
        }
        None => {
            let mut cmd = Cli::command();
            cmd.print_help()?;
            println!();
            Ok(ExitCode::SUCCESS)
        }
    }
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
            global_models_cache_file: global_codex_dir.join("models_cache.json"),
            global_version_file: global_codex_dir.join("version.json"),
            global_personality_migration_file: global_codex_dir.join(".personality_migration"),
            global_history_file: global_codex_dir.join("history.jsonl"),
            global_session_index_file: global_codex_dir.join("session_index.jsonl"),
            global_state_sqlite_file: global_codex_dir.join("state_5.sqlite"),
            global_sessions_dir: global_codex_dir.join("sessions"),
            global_skills_dir: global_codex_dir.join("skills"),
            global_memories_dir: global_codex_dir.join("memories"),
            global_rules_dir: global_codex_dir.join("rules"),
            global_vendor_imports_dir: global_codex_dir.join("vendor_imports"),
            global_log_dir: global_codex_dir.join("log"),
            global_shell_snapshots_dir: global_codex_dir.join("shell_snapshots"),
            global_sqlite_dir: global_codex_dir.join("sqlite"),
            global_cache_dir: global_codex_dir.join("cache"),
            global_tmp_dir: global_codex_dir.join("tmp"),
            active_account_file: root.join(".active_account"),
            legacy_last_account_file: root.join(".last_account"),
            touched_account_file: root.join(".touched_account"),
            session_pins_file: root.join(".session-account-pins.json"),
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
    Metadata {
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
    }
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
    object.insert("label".to_string(), Value::String(metadata.label.clone()));
    object.insert("email".to_string(), Value::String(metadata.email.clone()));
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
    if !metadata.free_plan_since.is_empty() {
        object.insert(
            "free_plan_since".to_string(),
            Value::String(metadata.free_plan_since.clone()),
        );
    }
    if !metadata.route_blocked_reason.is_empty() {
        object.insert(
            "route_blocked_reason".to_string(),
            Value::String(metadata.route_blocked_reason.clone()),
        );
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, format!("{}\n", serde_json::to_string_pretty(&root)?))?;
    Ok(())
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

fn resolve_account(env: &Env, query: &str) -> Result<String> {
    for account in list_accounts(env)? {
        if account == query {
            return Ok(account);
        }
        let meta = read_metadata(&env.metadata_file(&account));
        if (!meta.label.is_empty() && meta.label == query)
            || (!meta.email.is_empty() && meta.email == query)
        {
            return Ok(account);
        }
    }
    bail!("unknown account: {query}")
}

fn display_name(env: &Env, account: &str) -> Result<String> {
    let meta = read_metadata(&env.metadata_file(account));
    Ok(if meta.label.is_empty() {
        account.to_string()
    } else {
        meta.label
    })
}

fn auth_file_contents(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn auth_identity(path: &Path) -> AuthIdentity {
    let Ok(contents) = fs::read_to_string(path) else {
        return AuthIdentity::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&contents) else {
        return AuthIdentity::default();
    };
    let token = value
        .get("tokens")
        .and_then(Value::as_object)
        .and_then(|tokens| tokens.get("id_token"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let claims = token
        .split('.')
        .nth(1)
        .and_then(|payload| {
            let mut payload = payload.to_string();
            while payload.len() % 4 != 0 {
                payload.push('=');
            }
            base64::engine::general_purpose::URL_SAFE
                .decode(payload)
                .ok()
        })
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .unwrap_or(Value::Null);
    let auth_claims = claims
        .get("https://api.openai.com/auth")
        .and_then(Value::as_object);
    AuthIdentity {
        email: claims
            .get("email")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        name: claims
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        plan: auth_claims
            .and_then(|claims| claims.get("chatgpt_plan_type"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        account_id: value
            .get("tokens")
            .and_then(Value::as_object)
            .and_then(|tokens| tokens.get("account_id"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    }
}

fn slugify(value: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in value.chars().flat_map(|ch| ch.to_lowercase()) {
        let piece = match ch {
            'a'..='z' | '0'..='9' => {
                last_dash = false;
                out.push(ch);
                continue;
            }
            '@' => "-at-",
            '.' => "-dot-",
            '+' => "-plus-",
            '_' | '-' | ' ' => "-",
            _ => "",
        };
        if piece.is_empty() {
            continue;
        }
        for pch in piece.chars() {
            if pch == '-' {
                if last_dash || out.is_empty() {
                    continue;
                }
                last_dash = true;
            } else {
                last_dash = false;
            }
            out.push(pch);
        }
    }
    out.trim_matches('-').to_string()
}

fn unique_label(env: &Env, label: &str) -> Result<String> {
    let slug = slugify(label);
    if slug.is_empty() {
        bail!("could not derive account label");
    }
    if resolve_account(env, &slug).is_err() {
        return Ok(slug);
    }
    for idx in 2..1000 {
        let candidate = format!("{slug}-{idx}");
        if resolve_account(env, &candidate).is_err() {
            return Ok(candidate);
        }
    }
    bail!("could not find unique account label");
}

fn ensure_home(env: &Env, account: &str) -> Result<()> {
    fs::create_dir_all(env.account_home(account))?;
    Ok(())
}

fn find_existing_account_by_email(env: &Env, email: &str) -> Result<Option<String>> {
    if email.trim().is_empty() {
        return Ok(None);
    }
    let mut matches = Vec::new();
    for account in list_accounts(env)? {
        let meta = read_metadata(&env.metadata_file(&account));
        if meta.email != email {
            continue;
        }
        let friendly_label_penalty = if !meta.label.is_empty() && meta.label != account {
            0
        } else {
            1
        };
        matches.push((friendly_label_penalty, account.clone()));
    }
    matches.sort();
    Ok(matches.into_iter().next().map(|(_, account)| account))
}

fn write_metadata_from_auth(env: &Env, account: &str) -> Result<()> {
    let path = env.metadata_file(account);
    let auth = auth_identity(&env.auth_file(account));
    update_metadata_map(&path, |object| {
        object
            .entry("label".to_string())
            .or_insert(Value::String(account.to_string()));
        if !auth.email.is_empty() {
            object.insert("email".to_string(), Value::String(auth.email.clone()));
        }
        if !auth.name.is_empty() {
            object.insert("name".to_string(), Value::String(auth.name.clone()));
        }
        if !auth.plan.is_empty() {
            object.insert("plan".to_string(), Value::String(auth.plan.clone()));
            object.insert(
                "last_known_plan_type".to_string(),
                Value::String(auth.plan.clone()),
            );
            object.insert(
                "last_plan_seen_at".to_string(),
                Value::String(Utc::now().to_rfc3339()),
            );
        }
        object
            .entry("owner_machine".to_string())
            .or_insert(Value::String("unknown".to_string()));
        object
            .entry("last_login_machine".to_string())
            .or_insert(Value::String(String::new()));
        object
            .entry("last_login_at".to_string())
            .or_insert(Value::String(String::new()));
        object
            .entry("last_bootstrap_machine".to_string())
            .or_insert(Value::String(String::new()));
        object
            .entry("last_bootstrap_at".to_string())
            .or_insert(Value::String(String::new()));
        object
            .entry("last_used_machine".to_string())
            .or_insert(Value::String(String::new()));
        object
            .entry("last_used_at".to_string())
            .or_insert(Value::String(String::new()));
        object
            .entry("auth_source".to_string())
            .or_insert(Value::String("unknown".to_string()));
        object.insert(
            "metadata_machine".to_string(),
            Value::String(current_machine()),
        );
    })
}

fn fingerprint(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn update_auth_metadata(env: &Env, account: &str, source: &str) -> Result<()> {
    let path = env.metadata_file(account);
    let auth_path = env.auth_file(account);
    let auth = auth_identity(&auth_path);
    let raw_auth =
        serde_json::from_str::<Value>(&fs::read_to_string(&auth_path).unwrap_or_default())
            .unwrap_or(Value::Null);
    let machine = current_machine();
    let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let tokens = raw_auth
        .get("tokens")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let refresh = tokens
        .get("refresh_token")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let access = tokens
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let lineage_seed = if !refresh.is_empty() {
        refresh
    } else if !auth.account_id.is_empty() {
        auth.account_id.as_str()
    } else if !auth.email.is_empty() {
        auth.email.as_str()
    } else {
        account
    };
    update_metadata_map(&path, |object| {
        if !auth.email.is_empty() {
            object.insert("email".to_string(), Value::String(auth.email.clone()));
        }
        if !auth.name.is_empty() {
            object.insert("name".to_string(), Value::String(auth.name.clone()));
        }
        if !auth.plan.is_empty() {
            object.insert("plan".to_string(), Value::String(auth.plan.clone()));
            object.insert(
                "last_known_plan_type".to_string(),
                Value::String(auth.plan.clone()),
            );
            object.insert("last_plan_seen_at".to_string(), Value::String(now.clone()));
        }
        object.insert(
            "auth_lineage_id".to_string(),
            Value::String(fingerprint(lineage_seed)),
        );
        object.insert(
            "auth_refresh_fingerprint".to_string(),
            Value::String(fingerprint(refresh)),
        );
        object.insert(
            "auth_access_fingerprint".to_string(),
            Value::String(fingerprint(access)),
        );
        object.insert("auth_source".to_string(), Value::String(source.to_string()));
        object.insert(
            "metadata_machine".to_string(),
            Value::String(machine.clone()),
        );
        match source {
            "fresh_login" => {
                object.insert("owner_machine".to_string(), Value::String(machine.clone()));
                object.insert(
                    "last_login_machine".to_string(),
                    Value::String(machine.clone()),
                );
                object.insert("last_login_at".to_string(), Value::String(now.clone()));
            }
            "bootstrap_import" => {
                if object
                    .get("owner_machine")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .is_empty()
                {
                    object.insert(
                        "owner_machine".to_string(),
                        Value::String("unknown".to_string()),
                    );
                }
                object.insert(
                    "last_bootstrap_machine".to_string(),
                    Value::String(machine.clone()),
                );
                object.insert("last_bootstrap_at".to_string(), Value::String(now.clone()));
            }
            _ => {
                if object
                    .get("owner_machine")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .is_empty()
                {
                    object.insert(
                        "owner_machine".to_string(),
                        Value::String("unknown".to_string()),
                    );
                }
            }
        }
    })
}

fn ensure_shared_dir_link(target: &Path, shared: &Path, backup_suffix: &str) -> Result<()> {
    fs::create_dir_all(shared)?;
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
                .unwrap_or("dir"),
            backup_suffix
        ));
        if !backup.exists() {
            fs::rename(target, &backup)?;
        } else {
            remove_path_if_exists(target)?;
        }
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    symlink_path(shared, target)
}

fn ensure_shared_file_link(target: &Path, shared: &Path, backup_suffix: &str) -> Result<()> {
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
                .unwrap_or("file"),
            backup_suffix
        ));
        if !backup.exists() {
            fs::rename(target, &backup)?;
        } else {
            remove_path_if_exists(target)?;
        }
    }
    if let Some(parent) = shared.parent() {
        fs::create_dir_all(parent)?;
    }
    if !shared.exists() {
        fs::write(shared, "")?;
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    symlink_path(shared, target)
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

fn ensure_shared_config(env: &Env, account: &str) -> Result<()> {
    let account_codex_dir = env.codex_dir(account);
    fs::create_dir_all(&account_codex_dir)?;
    fs::create_dir_all(&env.global_codex_dir)?;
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
        &env.global_models_cache_file,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join("version.json"),
        &env.global_version_file,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_codex_dir.join(".personality_migration"),
        &env.global_personality_migration_file,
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
        &env.global_skills_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("memories"),
        &env.global_memories_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("rules"),
        &env.global_rules_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_codex_dir.join("vendor_imports"),
        &env.global_vendor_imports_dir,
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
    fs::create_dir_all(home_dir.join(".local"))?;
    fs::create_dir_all(env.base_home.join(".cache"))?;
    fs::create_dir_all(env.base_home.join(".local/share"))?;
    fs::create_dir_all(env.base_home.join(".local/state"))?;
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

fn refresh_external_usage_tracking(env: &Env, account: &str) {
    if account.is_empty() {
        return;
    }
    let cliproxy_home = env::var("CLIPROXY_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| env.base_home.join("cli-proxy-plus"));
    if !cliproxy_home.exists() {
        return;
    }
    let sync_script = cliproxy_home.join("sync-cdx-codex-auths");
    let codex_usage = cliproxy_home.join("codex-usage.py");
    let ai_usage = cliproxy_home.join("ai-usage.py");
    if sync_script.exists() {
        let _ = Command::new(&sync_script)
            .arg("--account")
            .arg(account)
            .status();
    }
    if codex_usage.exists() {
        let _ = Command::new("python3").arg(&codex_usage).status();
    }
    if ai_usage.exists() {
        let _ = Command::new("python3").arg(&ai_usage).status();
    }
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

fn account_records(env: &Env) -> Result<Vec<AccountRecord>> {
    let active = active_account(env).unwrap_or_default();
    let touched = touched_account(env).unwrap_or_default();
    let (sessions, last_session) = session_summary(env)?;
    let mut rows = Vec::new();
    for account in list_accounts(env)? {
        let meta = read_metadata(&env.metadata_file(&account));
        rows.push(AccountRecord {
            account: account.clone(),
            label: if meta.label.is_empty() {
                account.clone()
            } else {
                meta.label
            },
            email: meta.email,
            note: meta.note,
            favorite: meta.favorite,
            active: account == active,
            touched: account == touched,
            sessions,
            last_session: last_session.clone(),
            sessions_are_shared: true,
            last_known_plan_type: meta.last_known_plan_type,
            free_plan_since: meta.free_plan_since,
            route_blocked_reason: meta.route_blocked_reason,
        });
    }
    rows.sort_by(|left, right| {
        (
            !left.favorite,
            left.label.to_ascii_lowercase(),
            left.account.to_ascii_lowercase(),
        )
            .cmp(&(
                !right.favorite,
                right.label.to_ascii_lowercase(),
                right.account.to_ascii_lowercase(),
            ))
    });
    Ok(rows)
}

fn print_account_list(env: &Env) -> Result<()> {
    for row in account_records(env)? {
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

fn join_args(args: &[OsString]) -> String {
    args.iter()
        .map(|arg| arg.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

fn read_link_target(path: &Path) -> Option<PathBuf> {
    fs::read_link(path).ok()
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

fn quota_tool() -> Option<PathBuf> {
    env::var("CODEX_QUOTA_TOOL").ok().map(PathBuf::from)
}

fn usage_tool(live: bool) -> Option<PathBuf> {
    if live {
        env::var("AI_USAGE_LIVE_TOOL").ok().map(PathBuf::from)
    } else {
        env::var("AI_USAGE_TOOL").ok().map(PathBuf::from)
    }
}

fn scrub_provider_env(command: &mut Command) {
    // Wrapped Codex launches should follow saved ChatGPT auth, not ambient host overrides.
    for key in SCRUBBED_PROVIDER_ENV_VARS {
        command.env_remove(key);
    }
}

fn codex_env_command(env: &Env, account: &str) -> Result<Command> {
    let codex = find_command("codex")?;
    let home_dir = env.account_home(account);
    let mut command = Command::new(codex);
    scrub_provider_env(&mut command);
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
        } else if list_accounts(env)?.iter().any(|account| account == active) {
            println!("OK    active-account: {active}");
        } else {
            println!("WARN  active-account: {active} (not a saved account anymore)");
        }
    }
    if let Some(touched) = payload.get("touched_account").and_then(Value::as_str)
        && !touched.is_empty()
    {
        if list_accounts(env)?.iter().any(|account| account == touched) {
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
    for account in list_accounts(env)? {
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
                    let selected = pick_account(env)?;
                    let meta = read_metadata(&env.metadata_file(&selected));
                    if meta.email.is_empty() {
                        bail!("saved account has no email metadata: {selected}");
                    }
                    email_filters.push(meta.email);
                } else {
                    let status = Command::new(&quota_bin)
                        .arg("--active-only")
                        .args(&passthrough)
                        .status()?;
                    return Ok(exit_code(status.code()));
                }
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

fn run_usage(_env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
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
    let resolved = resolve_account(env, account)?;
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
    ensure_home(env, &resolved)?;
    ensure_shared_config(env, &resolved)?;
    ensure_shared_runtime_home(env, &resolved)?;
    if remember_active {
        set_marker(&env.active_account_file, &resolved)?;
    }
    set_marker(&env.touched_account_file, &resolved)?;
    let runtime = runtime_health_report(env, CleanupMode::Mutate);
    emit_runtime_cleanup_notice(&runtime, false, false, true);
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
    queue_post_run(
        env,
        &resolved,
        &before_marker,
        explicit_session_id.unwrap_or_default(),
    )?;
    Ok(exit_code(status.code()))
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

fn account_cached_quota_state(env: &Env, account: &str) -> Result<Option<String>> {
    let resolved = resolve_account(env, account)?;
    let meta = read_metadata(&env.metadata_file(&resolved));
    if meta.email.is_empty() {
        return Ok(None);
    }
    let Ok(cache_path) = env::var("CODEX_USAGE_CACHE_FILE").map(PathBuf::from) else {
        return Ok(None);
    };
    let Ok(contents) = fs::read_to_string(cache_path) else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_str::<Value>(&contents) else {
        return Ok(None);
    };
    let email = meta.email.to_ascii_lowercase();
    let Some(row) = value
        .get("accounts")
        .and_then(Value::as_array)
        .and_then(|rows| {
            rows.iter().find(|row| {
                row.get("email")
                    .and_then(Value::as_str)
                    .map(|value| value.eq_ignore_ascii_case(&email))
                    .unwrap_or(false)
            })
        })
    else {
        return Ok(None);
    };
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

    // Persist plan tracking in metadata
    let now = chrono::Utc::now().to_rfc3339();
    let meta_path = env.metadata_file(&resolved);
    let _ = update_metadata_map(&meta_path, |object| {
        object.insert(
            "last_known_plan_type".to_string(),
            Value::String(plan_type.clone()),
        );
        object.insert("last_plan_seen_at".to_string(), Value::String(now.clone()));
        if plan_type == "free" {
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

    let state = if plan_type == "free" {
        "FREE"
    } else if quota.get("error").is_some_and(|value| !value.is_null()) {
        "ERR"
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
    Ok(Some(state.to_string()))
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
        && account_cached_quota_state(env, &active)?.as_deref() == Some("OK")
    {
        return run_resume(env, &active, args);
    }
    run_repick_resume(env, args)
}

fn run_repick_resume(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let account = pick_account(env)?;
    set_marker(&env.active_account_file, &account)?;
    set_marker(&env.touched_account_file, &account)?;
    run_resume(env, &account, args)
}

type PickerRow = (String, String, String, String, String, String, String);

fn load_picker_rows(env: &Env) -> Result<Vec<PickerRow>> {
    let cache = env::var("CODEX_USAGE_CACHE_FILE")
        .ok()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or(Value::Null);
    let cache_rows = cache
        .get("accounts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut rows = Vec::new();
    for account in list_accounts(env)? {
        let meta = read_metadata(&env.metadata_file(&account));
        let email = meta.email.clone();
        let mut state = "-".to_string();
        let mut five = "-".to_string();
        let mut seven = "-".to_string();
        if !email.is_empty()
            && let Some(row) = cache_rows.iter().find(|row| {
                row.get("email")
                    .and_then(Value::as_str)
                    .map(|value| value.eq_ignore_ascii_case(&email))
                    .unwrap_or(false)
            })
        {
            let quota = row.get("quota").cloned().unwrap_or(Value::Null);
            let alerts = row
                .get("alerts")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if let Some(percent) = quota
                .get("primary_window")
                .and_then(|window| window.get("remaining_percent"))
            {
                five = format!("{}%", percent);
            }
            if let Some(percent) = quota
                .get("secondary_window")
                .and_then(|window| window.get("remaining_percent"))
            {
                seven = format!("{}%", percent);
            }
            state = if quota.get("error").is_some_and(|value| !value.is_null()) {
                "ERR".to_string()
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
                "STOP".to_string()
            } else if !alerts.is_empty() {
                "WARN".to_string()
            } else {
                "OK".to_string()
            };
        }
        rows.push((
            account.clone(),
            if meta.label.is_empty() {
                account
            } else {
                meta.label
            },
            email,
            meta.note,
            state,
            five,
            seven,
        ));
    }
    Ok(rows)
}

fn pick_account(env: &Env) -> Result<String> {
    let rows = load_picker_rows(env)?;
    if rows.is_empty() {
        bail!("no saved accounts yet");
    }
    eprintln!("Choose a Codex account\n");
    eprintln!(
        "  {:<3} {:<16} {:<6} {:<5} {:<5} {:<34} note",
        "#", "label", "state", "5h", "7d", "email"
    );
    eprintln!(
        "  {:<3} {:<16} {:<6} {:<5} {:<5} {:<34} --------------------",
        "---", "----------------", "------", "-----", "-----", "----------------------------------"
    );
    for (idx, row) in rows.iter().enumerate() {
        eprintln!(
            "  {:<3} {:<16} {:<6} {:<5} {:<5} {:<34} {}",
            format!("{})", idx + 1),
            row.1,
            row.4,
            row.5,
            row.6,
            if row.2.is_empty() { "-" } else { &row.2 },
            if row.3.is_empty() { "-" } else { &row.3 }
        );
    }
    eprint!("\nEnter number: ");
    io::stderr().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    let choice = input
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|choice| (1..=rows.len()).contains(choice))
        .ok_or_else(|| anyhow!("choice out of range"))?;
    let selected = &rows[choice - 1];
    if selected.4 == "STOP"
        && !confirm_action(&format!(
            "That account is STOP (5h {} / 7d {}). Use it anyway?",
            selected.5, selected.6
        ))?
    {
        bail!("selection cancelled");
    }
    Ok(selected.0.clone())
}

fn confirm_action(prompt: &str) -> Result<bool> {
    if !io::stdin().is_terminal() {
        return Ok(false);
    }
    eprint!("{prompt} [y/N]: ");
    io::stderr().flush()?;
    let mut reply = String::new();
    io::stdin().read_line(&mut reply)?;
    let reply = reply.trim().to_ascii_lowercase();
    Ok(reply == "y" || reply == "yes")
}

fn clear_marker_if_matches(path: &Path, expected: &str) -> Result<()> {
    if read_marker(path).as_deref() == Some(expected) {
        fs::remove_file(path).ok();
    }
    Ok(())
}

fn preferred_interactive_shell() -> Result<String> {
    if which::which("zsh").is_ok() {
        return Ok("zsh".to_string());
    }
    if which::which("bash").is_ok() {
        return Ok("bash".to_string());
    }
    bail!("could not find zsh or bash");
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

fn run_shell(env: &Env, account: &str) -> Result<ExitCode> {
    let resolved = resolve_account(env, account)?;
    ensure_home(env, &resolved)?;
    ensure_shared_config(env, &resolved)?;
    ensure_shared_runtime_home(env, &resolved)?;
    set_marker(&env.active_account_file, &resolved)?;
    set_marker(&env.touched_account_file, &resolved)?;
    let shell = preferred_interactive_shell()?;
    if shell == "zsh" {
        let zdotdir = ensure_account_shell_zdotdir(env, &resolved)?;
        let mut command = Command::new(which::which("zsh")?);
        command.arg("-i");
        command.env("HOME", env.account_home(&resolved));
        command.env("REAL_HOME", &env.base_home);
        command.env("ZDOTDIR", zdotdir);
        command.env("XDG_CONFIG_HOME", env.base_home.join(".config"));
        command.env("GH_CONFIG_DIR", env.base_home.join(".config/gh"));
        command.env("HISTFILE", env.account_home(&resolved).join(".zsh_history"));
        if let Ok(sock) = env::var("SSH_AUTH_SOCK") {
            command.env("SSH_AUTH_SOCK", sock);
        }
        let status = command.status()?;
        return Ok(exit_code(status.code()));
    }
    let rcfile = ensure_account_shell_bashrc(env, &resolved)?;
    let mut command = Command::new(which::which("bash")?);
    command.arg("--rcfile").arg(rcfile).arg("-i");
    command.env("HOME", env.account_home(&resolved));
    command.env("REAL_HOME", &env.base_home);
    command.env("XDG_CONFIG_HOME", env.base_home.join(".config"));
    command.env("GH_CONFIG_DIR", env.base_home.join(".config/gh"));
    command.env(
        "HISTFILE",
        env.account_home(&resolved).join(".bash_history"),
    );
    if let Ok(sock) = env::var("SSH_AUTH_SOCK") {
        command.env("SSH_AUTH_SOCK", sock);
    }
    let status = command.status()?;
    Ok(exit_code(status.code()))
}

fn print_login_identity_summary(env: &Env, account: &str) -> Result<()> {
    let auth = auth_identity(&env.auth_file(account));
    if !auth.email.is_empty() && !auth.plan.is_empty() {
        println!("Identity: {} · plan {}", auth.email, auth.plan);
    } else if !auth.email.is_empty() {
        println!("Identity: {}", auth.email);
    } else if !auth.plan.is_empty() {
        println!("Plan: {}", auth.plan);
    }
    Ok(())
}

fn callback_prompt_for_mode(login_mode: &str) -> &'static str {
    match login_mode {
        "ssh" => {
            "SSH mode: finish browser auth on your local machine, then paste the full http://localhost:.../auth/callback?... URL here."
        }
        _ => {
            "If you are on SSH, paste the final http://localhost:.../auth/callback?... URL here to finish login, or wait if this machine can receive localhost callbacks directly."
        }
    }
}

fn normalize_pasted_callback_url(raw: &str) -> Result<String> {
    let raw = raw.trim();
    let (scheme, rest) = if let Some(value) = raw.strip_prefix("http://") {
        ("http", value)
    } else if let Some(value) = raw.strip_prefix("https://") {
        ("https", value)
    } else {
        bail!("invalid callback url");
    };
    let slash = rest
        .find('/')
        .ok_or_else(|| anyhow!("invalid callback url"))?;
    let host_port = &rest[..slash];
    let path = &rest[slash..];
    if !path.starts_with("/auth/callback") {
        bail!("invalid callback url");
    }
    let host = host_port
        .trim_matches(|ch| ch == '[' || ch == ']')
        .split(':')
        .next()
        .unwrap_or_default();
    if !matches!(host, "localhost" | "127.0.0.1" | "::1") {
        bail!("invalid callback url");
    }
    Ok(format!("{scheme}://{host_port}{path}"))
}

fn submit_pasted_callback_url(callback_url: &str) -> Result<()> {
    let normalized = normalize_pasted_callback_url(callback_url)?;
    let response = ureq::get(&normalized).call();
    match response {
        Ok(response) if response.status().as_u16() < 400 => Ok(()),
        Ok(_) => bail!("callback delivery failed"),
        Err(err) => bail!("callback delivery failed: {err}"),
    }
}

fn auth_has_changed(initial: Option<&str>, path: &Path) -> bool {
    match (initial, auth_file_contents(path)) {
        (None, Some(_)) => true,
        (Some(before), Some(after)) => before != after,
        _ => false,
    }
}

fn kill_process_tree(root_pid: u32) {
    let mut system = System::new_all();
    system.refresh_processes(ProcessesToUpdate::All, true);
    fn descendants(system: &System, pid: Pid, acc: &mut Vec<Pid>) {
        for (child_pid, process) in system.processes() {
            if process.parent() == Some(pid) {
                descendants(system, *child_pid, acc);
                acc.push(*child_pid);
            }
        }
    }
    let pid = Pid::from_u32(root_pid);
    let mut kills = Vec::new();
    descendants(&system, pid, &mut kills);
    kills.push(pid);
    for pid in kills {
        let _ = Command::new("kill")
            .arg("-TERM")
            .arg(pid.as_u32().to_string())
            .status();
    }
    thread::sleep(Duration::from_millis(100));
    let _ = Command::new("kill")
        .arg("-KILL")
        .arg(root_pid.to_string())
        .status();
}

fn wait_for_login_completion(
    child: &mut std::process::Child,
    auth_path: &Path,
    options: &LoginOptions<'_>,
    initial_auth: Option<&str>,
) -> Result<()> {
    let read_timeout = env::var("CDX_PASTE_CALLBACK_READ_TIMEOUT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .map(Duration::from_secs_f64)
        .unwrap_or_else(|| Duration::from_secs(1));
    let retry_sleep = env::var("CDX_PASTE_CALLBACK_RETRY_SLEEP_SECONDS")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .map(Duration::from_secs_f64)
        .unwrap_or_else(|| Duration::from_secs_f64(0.2));
    let prompt_delay = env::var("CDX_PASTE_CALLBACK_PROMPT_DELAY_SECONDS")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .map(Duration::from_secs_f64)
        .unwrap_or_else(|| Duration::from_secs(1));
    let should_offer_callback = options.login_flag != Some("--device-auth");
    let (tx, rx) = mpsc::channel::<String>();
    if should_offer_callback {
        thread::spawn(move || {
            let mut line = String::new();
            if io::stdin().read_line(&mut line).is_ok() {
                let line = line.trim_end_matches(['\r', '\n']).to_string();
                if !line.is_empty() {
                    let _ = tx.send(line);
                }
            }
        });
    }
    let started_at = SystemTime::now();
    let mut prompt_shown = false;
    let mut wait_notice_shown = false;
    loop {
        if auth_has_changed(initial_auth, auth_path) {
            if !wait_notice_shown && should_offer_callback {
                eprintln!("Waiting for Codex to finish login and write auth...");
            }
            eprintln!("Login succeeded. Finishing account setup...");
            kill_process_tree(child.id());
            let _ = child.wait();
            return Ok(());
        }

        if let Some(status) = child.try_wait()? {
            if status.success() && auth_path.exists() {
                return Ok(());
            }
            if auth_path.exists() {
                return Ok(());
            }
            bail!("login finished but auth file was not created");
        }

        if should_offer_callback {
            let elapsed = started_at.elapsed().unwrap_or_default();
            if !prompt_shown && elapsed >= prompt_delay {
                eprintln!("{}", callback_prompt_for_mode(options.login_mode));
                prompt_shown = true;
            }
            match rx.try_recv() {
                Ok(callback_url) => match submit_pasted_callback_url(&callback_url) {
                    Ok(()) => {
                        eprintln!("Delivered callback to the local login server.");
                        if !wait_notice_shown {
                            eprintln!("Waiting for Codex to finish login and write auth...");
                            wait_notice_shown = true;
                        }
                    }
                    Err(err) => {
                        if err.to_string().contains("invalid callback url") {
                            eprintln!(
                                "That was not a valid localhost callback URL. Paste the full http://localhost:.../auth/callback?... URL."
                            );
                        }
                    }
                },
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }

        let sleep_for = if should_offer_callback {
            read_timeout.min(retry_sleep)
        } else {
            retry_sleep
        };
        thread::sleep(sleep_for);
    }
}

fn spawn_login_command(
    env: &Env,
    account_name: &str,
    options: &LoginOptions<'_>,
) -> Result<std::process::Child> {
    let mut command = codex_env_command(env, account_name)?;
    command.arg("login");
    if let Some(flag) = options.login_flag {
        command.arg(flag);
    }
    command.stdin(std::process::Stdio::null());
    command
        .spawn()
        .context("failed to spawn codex login command")
}

fn auto_login(env: &Env, options: &LoginOptions<'_>) -> Result<ExitCode> {
    fs::create_dir_all(&env.root)?;
    let tmp_name = format!(
        ".pending.{}",
        Utc::now().timestamp_nanos_opt().unwrap_or_default()
    );
    let tmp_home = env.account_home(&tmp_name);
    ensure_home(env, &tmp_name)?;
    ensure_shared_config(env, &tmp_name)?;
    ensure_shared_runtime_home(env, &tmp_name)?;
    let auth_path = env.auth_file(&tmp_name);
    let mut child = spawn_login_command(env, &tmp_name, options)?;
    wait_for_login_completion(&mut child, &auth_path, options, None)?;
    if !auth_path.exists() {
        fs::remove_dir_all(&tmp_home).ok();
        bail!("login finished but auth file was not created");
    }
    let auth = auth_identity(&auth_path);
    let existing_account = find_existing_account_by_email(env, &auth.email)?;
    let reused_existing = existing_account.is_some();
    let final_label;
    if let Some(existing_account) = existing_account {
        final_label = existing_account;
        if let Some(parent) = env.auth_file(&final_label).parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&auth_path, env.auth_file(&final_label))?;
        fs::remove_dir_all(&tmp_home).ok();
    } else {
        let label = if !auth.email.is_empty() {
            slugify(&auth.email)
        } else if !auth.account_id.is_empty() {
            slugify(&auth.account_id)
        } else {
            "account".to_string()
        };
        final_label = unique_label(env, &label)?;
        fs::rename(&tmp_home, env.account_home(&final_label))?;
    }
    ensure_shared_config(env, &final_label)?;
    ensure_shared_runtime_home(env, &final_label)?;
    write_metadata_from_auth(env, &final_label)?;
    update_auth_metadata(env, &final_label, "fresh_login")?;
    set_marker(&env.active_account_file, &final_label)?;
    set_marker(&env.touched_account_file, &final_label)?;
    mark_account_used(env, &final_label)?;
    if reused_existing {
        println!(
            "Updated account from fresh login: {}",
            display_name(env, &final_label)?
        );
    } else {
        println!("Saved account as: {final_label}");
    }
    print_login_identity_summary(env, &final_label)?;
    refresh_external_usage_tracking(env, &final_label);
    Ok(ExitCode::SUCCESS)
}

fn login_existing_account(
    env: &Env,
    account: &str,
    options: &LoginOptions<'_>,
) -> Result<ExitCode> {
    let resolved = resolve_account(env, account)?;
    ensure_home(env, &resolved)?;
    ensure_shared_config(env, &resolved)?;
    ensure_shared_runtime_home(env, &resolved)?;
    let _ = run_session_passthrough(env, "canonicalize-rollout-paths", Vec::<OsString>::new());
    let _ = run_session_passthrough(
        env,
        "cleanup-stale-mcp",
        vec![
            OsString::from("--quiet"),
            OsString::from("--trigger-source"),
            OsString::from("launch"),
        ],
    );
    set_marker(&env.active_account_file, &resolved)?;
    set_marker(&env.touched_account_file, &resolved)?;
    let auth_path = env.auth_file(&resolved);
    let initial_auth = auth_file_contents(&auth_path);
    let mut child = spawn_login_command(env, &resolved, options)?;
    wait_for_login_completion(&mut child, &auth_path, options, initial_auth.as_deref())?;
    update_auth_metadata(env, &resolved, "fresh_login")?;
    mark_account_used(env, &resolved)?;
    println!("Updated login for: {}", display_name(env, &resolved)?);
    print_login_identity_summary(env, &resolved)?;
    refresh_external_usage_tracking(env, &resolved);
    Ok(ExitCode::SUCCESS)
}

fn run_login(
    env: &Env,
    requested: Option<&str>,
    _browser: bool,
    ssh: bool,
    device: bool,
) -> Result<ExitCode> {
    let options = if device {
        LoginOptions {
            login_flag: Some("--device-auth"),
            login_mode: "device",
        }
    } else if ssh {
        LoginOptions {
            login_flag: None,
            login_mode: "ssh",
        }
    } else {
        LoginOptions {
            login_flag: None,
            login_mode: "browser",
        }
    };
    match requested {
        Some(account) => login_existing_account(env, account, &options),
        None => auto_login(env, &options),
    }
}

fn read_session_start(path: &Path) -> Result<Option<SessionRow>> {
    let file = fs::File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut first = String::new();
    if reader.read_line(&mut first)? == 0 {
        return Ok(None);
    }
    let value = serde_json::from_str::<Value>(first.trim()).unwrap_or(Value::Null);
    let payload = value.get("payload").cloned().unwrap_or(Value::Null);
    let session_id = payload
        .get("id")
        .or_else(|| value.get("id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if session_id.is_empty() {
        return Ok(None);
    }
    let cwd = payload
        .get("cwd")
        .or_else(|| value.get("cwd"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let modified_at = path
        .metadata()?
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    Ok(Some(SessionRow {
        session_id,
        title: String::new(),
        cwd,
        modified_at,
    }))
}

fn read_thread_name_index(path: &Path) -> std::collections::BTreeMap<String, String> {
    let Ok(contents) = fs::read_to_string(path) else {
        return Default::default();
    };
    let mut index = std::collections::BTreeMap::new();
    for line in contents.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let session_id = row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if session_id.is_empty() {
            continue;
        }
        index.insert(
            session_id.to_string(),
            row.get("thread_name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        );
    }
    index
}

fn read_session_pin_map(path: &Path) -> std::collections::BTreeMap<String, String> {
    let Ok(contents) = fs::read_to_string(path) else {
        return Default::default();
    };
    let Ok(payload) = serde_json::from_str::<Value>(&contents) else {
        return Default::default();
    };
    payload
        .as_object()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(session_id, entry)| {
            entry
                .get("account")
                .and_then(Value::as_str)
                .map(|account| (session_id, account.to_string()))
        })
        .collect()
}

fn run_sessions(env: &Env, account: Option<&str>) -> Result<ExitCode> {
    if let Some(account) = account {
        let resolved = resolve_account(env, account)?;
        set_marker(&env.touched_account_file, &resolved)?;
    }
    let _ = run_session_passthrough(env, "sync-names", Vec::<OsString>::new());
    let mut files = Vec::new();
    visit_jsonl_files(&env.global_sessions_dir, &mut |path| {
        files.push(path.to_path_buf());
        Ok(())
    })?;
    files.sort_by(|left, right| {
        let l = left.metadata().and_then(|m| m.modified()).ok();
        let r = right.metadata().and_then(|m| m.modified()).ok();
        r.cmp(&l)
    });
    if files.is_empty() {
        println!("No local sessions saved for this account.");
        return Ok(ExitCode::SUCCESS);
    }
    let thread_names = read_thread_name_index(&env.global_session_index_file);
    let pins = read_session_pin_map(&env.session_pins_file);
    let mut labels = std::collections::BTreeMap::new();
    for account in list_accounts(env)? {
        labels.insert(account.clone(), display_name(env, &account)?);
    }
    let latest_session = files
        .first()
        .and_then(|path| read_session_start(path).ok().flatten())
        .map(|row| row.session_id)
        .unwrap_or_default();
    for path in files {
        let Some(mut row) = read_session_start(&path)? else {
            continue;
        };
        row.title = thread_names
            .get(&row.session_id)
            .cloned()
            .unwrap_or_default();
        let ts = DateTime::<Local>::from(
            UNIX_EPOCH + std::time::Duration::from_secs(row.modified_at.max(0) as u64),
        )
        .format("%Y-%m-%d %H:%M")
        .to_string();
        let age_days = (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64
            - row.modified_at)
            / 86_400;
        let mut badges = Vec::new();
        if row.session_id == latest_session {
            badges.push("active");
        }
        if age_days >= 30 {
            badges.push("old");
        } else if age_days >= 7 {
            badges.push("stale");
        }
        let pinned_account = pins.get(&row.session_id).cloned().unwrap_or_default();
        let pinned_label = if pinned_account.is_empty() {
            "-".to_string()
        } else {
            labels
                .get(&pinned_account)
                .cloned()
                .unwrap_or(pinned_account)
        };
        let badge_text = if badges.is_empty() {
            "-".to_string()
        } else {
            badges.join(",")
        };
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            ts,
            row.session_id,
            if row.title.is_empty() {
                "-"
            } else {
                &row.title
            },
            &badge_text,
            if row.cwd.is_empty() { "-" } else { &row.cwd },
            pinned_label
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn clone_account(env: &Env, account: &str, new_label: &str) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    let target = slugify(new_label);
    if target.is_empty() {
        bail!("could not derive account label");
    }
    let target_home = env.account_home(&target);
    if target_home.exists() {
        bail!("target account already exists: {target}");
    }
    if let Some(parent) = env.auth_file(&target).parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(env.auth_file(&resolved), env.auth_file(&target))?;
    if env.metadata_file(&resolved).exists() {
        fs::copy(env.metadata_file(&resolved), env.metadata_file(&target))?;
    }
    ensure_shared_config(env, &target)?;
    ensure_shared_runtime_home(env, &target)?;
    set_metadata_value(env, &target, "label", Value::String(target.clone()))?;
    update_auth_metadata(env, &target, "bootstrap_import")?;
    set_marker(&env.touched_account_file, &target)?;
    println!("Cloned {resolved} -> {target}");
    Ok(())
}

fn export_accounts(env: &Env, scope: &str, archive: Option<&str>) -> Result<()> {
    let mut sources = Vec::new();
    let archive_path = if scope == "--all" {
        sources = list_accounts(env)?;
        if sources.is_empty() {
            bail!("no saved accounts to export");
        }
        archive.unwrap_or("cdx-accounts.tar.gz").to_string()
    } else {
        let resolved = resolve_account(env, scope)?;
        sources.push(resolved.clone());
        archive
            .unwrap_or(&format!("cdx-{resolved}.tar.gz"))
            .to_string()
    };
    let mut command = Command::new("tar");
    command
        .arg("-czf")
        .arg(&archive_path)
        .arg("-C")
        .arg(&env.root);
    for account in &sources {
        command.arg(format!("{account}/.codex/auth.json"));
        if env.metadata_file(account).exists() {
            command.arg(format!("{account}/.codex-account.json"));
        }
    }
    let status = command.status().context("failed to run tar for export")?;
    if !status.success() {
        bail!("failed to export account archive");
    }
    println!("Exported {} account(s) to {}", sources.len(), archive_path);
    Ok(())
}

fn archive_entries(archive_path: &str) -> Result<Vec<String>> {
    let output = Command::new("tar")
        .arg("-tzf")
        .arg(archive_path)
        .output()
        .context("failed to inspect archive")?;
    if !output.status.success() {
        bail!("failed to inspect archive");
    }
    let mut entries = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split('/').next().map(|value| value.to_string()))
        .filter(|entry| !entry.is_empty())
        .collect::<Vec<_>>();
    entries.sort();
    entries.dedup();
    Ok(entries)
}

fn import_accounts(env: &Env, archive_path: &str, force: bool) -> Result<()> {
    if !Path::new(archive_path).exists() {
        bail!("archive not found: {archive_path}");
    }
    fs::create_dir_all(&env.root)?;
    let entries = archive_entries(archive_path)?;
    let existing = entries
        .iter()
        .filter(|entry| env.account_home(entry).exists())
        .cloned()
        .collect::<Vec<_>>();
    if !existing.is_empty() && !force {
        bail!(
            "import would overwrite existing account(s): {} (use --force)",
            existing.join(" ")
        );
    }
    for entry in existing {
        fs::remove_dir_all(env.account_home(&entry))?;
    }
    let status = Command::new("tar")
        .arg("-xzf")
        .arg(archive_path)
        .arg("-C")
        .arg(&env.root)
        .status()
        .context("failed to import archive")?;
    if !status.success() {
        bail!("failed to import archive");
    }
    for entry in entries {
        ensure_shared_config(env, &entry)?;
        write_metadata_from_auth(env, &entry)?;
        update_auth_metadata(env, &entry, "bootstrap_import")?;
    }
    println!("Imported archive: {archive_path}");
    Ok(())
}

fn remove_account(env: &Env, account: &str, force: bool) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    if !force
        && !confirm_action(&format!(
            "Remove account {} and its saved auth?",
            display_name(env, &resolved)?
        ))?
    {
        bail!("remove cancelled");
    }
    let home = env.account_home(&resolved);
    if which::which("/usr/bin/trash").is_ok() {
        let status = Command::new("/usr/bin/trash").arg(&home).status()?;
        if !status.success() {
            bail!("failed to trash {}", home.display());
        }
    } else {
        fs::remove_dir_all(&home)?;
    }
    clear_marker_if_matches(&env.active_account_file, &resolved)?;
    clear_marker_if_matches(&env.touched_account_file, &resolved)?;
    println!("Removed {resolved}");
    Ok(())
}

fn run_logout(env: &Env, account: &str, force: bool) -> Result<ExitCode> {
    let resolved = resolve_account(env, account)?;
    if !force && !confirm_action(&format!("Log out {}?", display_name(env, &resolved)?))? {
        bail!("logout cancelled");
    }
    run_codex_command(env, &resolved, None, false, &[OsString::from("logout")])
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

fn install(env: &Env) -> Result<()> {
    let repo_root = detect_repo_root()?
        .ok_or_else(|| anyhow!("codex-account install must run from a repo checkout"))?;
    build_release_binaries(&repo_root)?;
    let bin_dir = detect_bin_dir(&env.base_home);
    fs::create_dir_all(&bin_dir)?;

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

    let shell = detect_shell_kind()?;
    let rc_file = detect_shell_rc(&env.base_home, shell)?;
    if let Some(parent) = rc_file.parent() {
        fs::create_dir_all(parent)?;
    }
    if !rc_file.exists() {
        fs::File::create(&rc_file)?;
    }

    let block = render_shell_block(
        shell,
        &bin_dir,
        &bin_dir.join(binary_name("codex-account")),
        &repo_root
            .join("target")
            .join("release")
            .join(binary_name("droid-account")),
    );
    update_rc_block(&rc_file, &block)?;

    println!(
        "Linked wrapper: {} -> {}",
        bin_dir.join(binary_name("codex-account")).display(),
        codex_account_bin.display()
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
    println!("Updated shell rc: {}", rc_file.display());
    Ok(())
}

fn uninstall(env: &Env) -> Result<()> {
    let bin_dir = detect_bin_dir(&env.base_home);
    for name in [
        "codex-account",
        "codex-auth",
        "codex-session",
        "cdx-panel",
        "droid-account",
    ] {
        remove_path_if_exists(&bin_dir.join(binary_name(name)))?;
    }
    if let Ok(shell) = detect_shell_kind() {
        let rc_file = detect_shell_rc(&env.base_home, shell)?;
        if rc_file.exists() {
            remove_rc_block(&rc_file)?;
            println!("Updated shell rc: {}", rc_file.display());
        }
    }
    Ok(())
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
        .unwrap_or_else(|_| base_home.join(".local").join("bin"))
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

fn detect_shell_rc(base_home: &Path, shell: ShellKind) -> Result<PathBuf> {
    if let Ok(value) = env::var("CDX_WRAPPER_RC_FILE") {
        return Ok(PathBuf::from(value));
    }
    let path = match shell {
        ShellKind::Zsh => base_home.join(".zshrc"),
        ShellKind::Bash => base_home.join(".bashrc"),
        ShellKind::PowerShell => base_home
            .join("Documents")
            .join("PowerShell")
            .join("Microsoft.PowerShell_profile.ps1"),
    };
    Ok(path)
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
fn symlink_path(src: &Path, dst: &Path) -> Result<()> {
    use std::os::unix::fs::symlink;

    remove_path_if_exists(dst)?;
    symlink(src, dst)
        .with_context(|| format!("failed to link {} -> {}", dst.display(), src.display()))?;
    Ok(())
}

#[cfg(not(unix))]
fn symlink_path(src: &Path, dst: &Path) -> Result<()> {
    remove_path_if_exists(dst)?;
    if src.is_dir() {
        fs::create_dir_all(dst)?;
    } else {
        fs::copy(src, dst)
            .with_context(|| format!("failed to copy {} -> {}", src.display(), dst.display()))?;
    }
    Ok(())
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

fn shell_single_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r#"'\''"#))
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

    #[test]
    fn scrub_provider_env_removes_host_openai_overrides() {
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
            assert_eq!(envs.get(*key), Some(&None), "expected {key} to be removed");
        }
    }
}
