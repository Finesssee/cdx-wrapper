use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, anyhow, bail};
use cdx_wrapper::{ShellKind, default_base_home, droid_shell_init};
use clap::{CommandFactory, Parser, Subcommand};
use serde::Serialize;
use serde_json::Value;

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
    }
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
