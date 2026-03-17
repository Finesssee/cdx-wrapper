use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, anyhow, bail};
use cdx_wrapper::{ShellKind, default_base_home, droid_shell_init};
use clap::{CommandFactory, Parser, Subcommand};
use serde::Serialize;
use serde_json::{Map, Value};

#[derive(Parser, Debug)]
#[command(name = "droid-account")]
#[command(
    about = "Droid multi-account wrapper",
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
    Panel,
    Doctor,
    Audit,
    Usage {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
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
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

#[derive(Clone, Debug)]
struct Env {
    root: PathBuf,
    active_account_file: PathBuf,
    touched_account_file: PathBuf,
}

#[derive(Clone, Debug, Default)]
struct Metadata {
    label: String,
    email: String,
    note: String,
    shared_sessions: bool,
    favorite: bool,
}

#[derive(Clone, Debug, Serialize)]
struct AccountRecord {
    account: String,
    label: String,
    email: String,
    note: String,
    shared_sessions: bool,
}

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
            print!("{}", droid_shell_init(shell));
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::List { json }) => {
            let rows = list_records(&env)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&rows)?);
            } else {
                for row in rows {
                    println!(
                        "{}\t{}\t{}\t{}",
                        row.label, row.email, row.account, row.note
                    );
                }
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
            println!("{resolved}");
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Touched) => {
            let account =
                touched_account(&env).ok_or_else(|| anyhow!("no touched account recorded yet"))?;
            println!("{account}");
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Panel) => fallback_to_legacy(vec![OsString::from("panel")]),
        Some(Commands::Doctor) => {
            run_doctor(&env)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Audit) => {
            run_audit(&env)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Usage { args }) => run_usage(args),
        Some(Commands::Favorite { account, mode }) => {
            set_favorite(&env, &account, mode.as_deref().unwrap_or("toggle"))?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Rename { account, new_label }) => {
            set_metadata_value(&env, &account, "label", Value::String(new_label.clone()))?;
            println!(
                "Renamed {} -> {}",
                resolve_account(&env, &account)?,
                new_label
            );
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Note { account, text }) => {
            let resolved = resolve_account(&env, &account)?;
            set_metadata_value(&env, &resolved, "note", Value::String(join_args(&text)))?;
            println!(
                "Updated note for {}",
                display_name(&env, &resolved).unwrap_or(resolved)
            );
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Status { account }) => {
            run_status(&env, &account)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::External(args)) => fallback_to_legacy(args),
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
        let root = env::var("DROID_ACCOUNT_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| base_home.join(".droid-accounts"));
        Ok(Self {
            root: root.clone(),
            active_account_file: root.join(".active_account"),
            touched_account_file: root.join(".touched_account"),
        })
    }

    fn account_home(&self, account: &str) -> PathBuf {
        self.root.join(account)
    }

    fn auth_file(&self, account: &str) -> PathBuf {
        self.account_home(account)
            .join(".factory")
            .join("auth.encrypted")
    }

    fn metadata_file(&self, account: &str) -> PathBuf {
        self.account_home(account).join(".droid-account.json")
    }
}

fn read_marker(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn set_marker(path: &Path, value: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, format!("{value}\n"))?;
    Ok(())
}

fn active_account(env: &Env) -> Option<String> {
    read_marker(&env.active_account_file)
}

fn touched_account(env: &Env) -> Option<String> {
    read_marker(&env.touched_account_file)
}

fn read_metadata(path: &Path) -> Metadata {
    let Ok(contents) = fs::read_to_string(path) else {
        return Metadata {
            shared_sessions: true,
            ..Metadata::default()
        };
    };
    let Ok(value) = serde_json::from_str::<Value>(&contents) else {
        return Metadata {
            shared_sessions: true,
            ..Metadata::default()
        };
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
        shared_sessions: value
            .get("shared_sessions")
            .and_then(|value| match value {
                Value::Bool(flag) => Some(*flag),
                Value::String(text) => Some(matches!(
                    text.to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )),
                _ => None,
            })
            .unwrap_or(true),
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
    }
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

fn list_records(env: &Env) -> Result<Vec<AccountRecord>> {
    let mut rows = Vec::new();
    for account in list_accounts(env)? {
        let meta = read_metadata(&env.metadata_file(&account));
        rows.push(AccountRecord {
            account: account.clone(),
            label: if meta.label.is_empty() {
                account
            } else {
                meta.label
            },
            email: meta.email,
            note: meta.note,
            shared_sessions: meta.shared_sessions,
        });
    }
    rows.sort_by(|left, right| {
        left.label
            .to_ascii_lowercase()
            .cmp(&right.label.to_ascii_lowercase())
            .then(left.account.cmp(&right.account))
    });
    Ok(rows)
}

fn join_args(args: &[OsString]) -> String {
    args.iter()
        .map(|arg| arg.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

fn display_name(env: &Env, account: &str) -> Result<String> {
    let meta = read_metadata(&env.metadata_file(account));
    Ok(if meta.label.is_empty() {
        account.to_string()
    } else {
        meta.label
    })
}

fn read_link_target(path: &Path) -> Option<PathBuf> {
    fs::read_link(path).ok()
}

fn run_doctor(env: &Env) -> Result<()> {
    let mut failures = 0usize;
    let base_home = default_base_home();
    let global_factory_dir = base_home.join(".factory");
    if global_factory_dir.exists() {
        println!("OK    global-factory: {}", global_factory_dir.display());
    } else {
        failures += 1;
        println!(
            "FAIL  global-factory missing: {}",
            global_factory_dir.display()
        );
    }
    for account in list_accounts(env)? {
        let home_dir = env.account_home(&account);
        let factory_dir = home_dir.join(".factory");
        let meta = read_metadata(&env.metadata_file(&account));
        let auth_path = env.auth_file(&account);
        if auth_path.exists() {
            println!("OK    {} auth: {}", account, auth_path.display());
        } else {
            failures += 1;
            println!("FAIL  {} auth missing", account);
            continue;
        }
        if meta.shared_sessions {
            let sessions_ok = read_link_target(&factory_dir.join("sessions"))
                .map(|target| target == global_factory_dir.join("sessions"))
                .unwrap_or(false);
            let history_ok = read_link_target(&factory_dir.join("history.json"))
                .map(|target| target == global_factory_dir.join("history.json"))
                .unwrap_or(false);
            if sessions_ok {
                println!("OK    {} sessions: shared", account);
            } else {
                failures += 1;
                println!("FAIL  {} sessions not shared", account);
            }
            if history_ok {
                println!("OK    {} history: shared", account);
            } else {
                failures += 1;
                println!("FAIL  {} history not shared", account);
            }
        }
    }
    if failures == 0 {
        println!("OK    doctor: all checks passed");
        Ok(())
    } else {
        println!("FAIL  doctor: {failures} check(s) failed");
        bail!("doctor failed")
    }
}

fn run_audit(env: &Env) -> Result<()> {
    let usage_rows = droid_usage_cache_file()
        .map(load_droid_usage)
        .unwrap_or_default();
    println!("label\temail\tshared\tfavorite\thas_auth\ttracked_sessions\tquota_status");
    for account in list_accounts(env)? {
        let meta = read_metadata(&env.metadata_file(&account));
        let root_key = env
            .account_home(&account)
            .join(".factory")
            .canonicalize()
            .unwrap_or_else(|_| env.account_home(&account).join(".factory"));
        let usage = usage_rows
            .get(root_key.to_string_lossy().as_ref())
            .cloned()
            .unwrap_or(Value::Null);
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}",
            if meta.label.is_empty() {
                &account
            } else {
                &meta.label
            },
            meta.email,
            if meta.shared_sessions { "yes" } else { "no" },
            if meta.favorite { "yes" } else { "no" },
            if env.auth_file(&account).exists() {
                "yes"
            } else {
                "no"
            },
            usage
                .get("tracked_sessions")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            usage
                .get("quota_status")
                .and_then(Value::as_str)
                .unwrap_or("-"),
        );
    }
    Ok(())
}

fn load_droid_usage(path: PathBuf) -> std::collections::BTreeMap<String, Value> {
    let Ok(contents) = fs::read_to_string(path) else {
        return Default::default();
    };
    let Ok(value) = serde_json::from_str::<Value>(&contents) else {
        return Default::default();
    };
    let mut rows = std::collections::BTreeMap::new();
    if let Some(items) = value.get("roots").and_then(Value::as_array) {
        for row in items {
            if let Some(root) = row.get("root").and_then(Value::as_str) {
                rows.insert(root.to_string(), row.clone());
            }
        }
    }
    rows
}

fn droid_usage_cache_file() -> Option<PathBuf> {
    env::var("DROID_USAGE_CACHE_FILE").ok().map(PathBuf::from)
}

fn run_usage(args: Vec<OsString>) -> Result<ExitCode> {
    let usage_bin = env::var("DROID_USAGE_TOOL")
        .map(PathBuf::from)
        .map_err(|_| anyhow!("droid usage tool not configured; set DROID_USAGE_TOOL"))?;
    if !usage_bin.exists() {
        bail!("droid usage tool not found: {}", usage_bin.display());
    }
    let status = Command::new(usage_bin).args(args).status()?;
    Ok(exit_code(status.code()))
}

fn set_favorite(env: &Env, account: &str, mode: &str) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    let current = read_metadata(&env.metadata_file(&resolved)).favorite;
    let next = match mode {
        "on" | "yes" | "true" | "1" => true,
        "off" | "no" | "false" | "0" => false,
        "toggle" => !current,
        _ => bail!("usage: droid-account favorite <account> [on|off|toggle]"),
    };
    set_metadata_value(
        env,
        &resolved,
        "favorite",
        Value::String(if next { "yes" } else { "" }.to_string()),
    )?;
    Ok(())
}

fn run_status(env: &Env, account: &str) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    let home_dir = env.account_home(&resolved);
    let meta = read_metadata(&env.metadata_file(&resolved));
    println!(
        "label: {}",
        if meta.label.is_empty() {
            resolved.clone()
        } else {
            meta.label
        }
    );
    println!("email: {}", meta.email);
    println!(
        "shared_sessions: {}",
        if meta.shared_sessions {
            "true"
        } else {
            "false"
        }
    );
    println!(
        "has_auth: {}",
        if env.auth_file(&resolved).exists() {
            "yes"
        } else {
            "no"
        }
    );
    println!("home: {}", home_dir.display());
    Ok(())
}

fn fallback_to_legacy(args: Vec<OsString>) -> Result<ExitCode> {
    let legacy = legacy_wrapper_path()?
        .ok_or_else(|| anyhow!("legacy droid-account script not found for fallback"))?;
    let status = Command::new(legacy).args(args).status()?;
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
    if let Some(parent) = exe.parent() {
        if parent
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name == "release" || name == "debug")
        {
            if let Some(target_dir) = parent.parent() {
                if target_dir.file_name().and_then(|name| name.to_str()) == Some("target") {
                    if let Some(repo_root) = target_dir.parent() {
                        if repo_root.join("Cargo.toml").exists() {
                            return Ok(Some(repo_root.to_path_buf()));
                        }
                    }
                }
            }
        }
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
    let path = repo_root.join("bin").join("droid-account");
    if path.exists() {
        Ok(Some(path))
    } else {
        Ok(None)
    }
}

fn exit_code(code: Option<i32>) -> ExitCode {
    match code {
        Some(code) if (0..=255).contains(&code) => ExitCode::from(code as u8),
        Some(_) => ExitCode::from(1),
        None => ExitCode::from(1),
    }
}
