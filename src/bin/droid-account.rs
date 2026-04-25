use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use cdx_wrapper::{ShellKind, default_base_home, droid_shell_init};
use chrono::{DateTime, Local};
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
    Sharing {
        account: String,
        mode: String,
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
    SmartResume {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    RepickResume {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    Resume {
        account: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    Sessions,
    Login {
        account: Option<String>,
    },
    Clone {
        account: String,
        new_label: String,
    },
    Remove {
        #[arg(long)]
        force: bool,
        account: String,
    },
    Logout {
        account: String,
    },
    Shell {
        account: String,
    },
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

#[derive(Clone, Debug)]
struct Env {
    base_home: PathBuf,
    root: PathBuf,
    active_account_file: PathBuf,
    touched_account_file: PathBuf,
    global_factory_dir: PathBuf,
    global_sessions_dir: PathBuf,
    global_history_file: PathBuf,
    global_agents_file: PathBuf,
    global_settings_file: PathBuf,
    global_droids_dir: PathBuf,
    global_plugins_dir: PathBuf,
    global_skills_dir: PathBuf,
    global_tools_dir: PathBuf,
    global_certs_dir: PathBuf,
    global_sounds_dir: PathBuf,
    global_snapshots_dir: PathBuf,
    session_pins_file: PathBuf,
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
        Some(Commands::Panel) => run_panel(&env),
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
        Some(Commands::Sharing { account, mode }) => {
            set_sharing_mode(&env, &account, &mode)?;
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
        Some(Commands::Pick { args }) => {
            let account = pick_account(&env)?;
            run_droid_command(&env, &account, None, true, &args)
        }
        Some(Commands::SmartResume { args }) => run_smart_resume(&env, args),
        Some(Commands::RepickResume { args }) => run_repick_resume(&env, args),
        Some(Commands::Resume { account, args }) => run_resume(&env, &account, args),
        Some(Commands::Sessions) => run_sessions(&env),
        Some(Commands::Login { account }) => run_login(&env, account.as_deref()),
        Some(Commands::Clone { account, new_label }) => {
            clone_account(&env, &account, &new_label)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Remove { force, account }) => {
            remove_account(&env, &account, force)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Logout { account }) => {
            logout_account(&env, &account)?;
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Shell { account }) => run_shell(&env, &account),
        Some(Commands::External(args)) => {
            if let Some(first) = args.first() {
                let first = first.to_string_lossy().to_string();
                if !first.starts_with('-') && resolve_account(&env, &first).is_ok() {
                    return run_droid_command(&env, &first, None, true, &args[1..]);
                }
                bail!("unknown command or account: {first}");
            }
            bail!("missing command")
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
        let root = env::var("DROID_ACCOUNT_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| base_home.join(".droid-accounts"));
        Ok(Self {
            base_home: base_home.clone(),
            root: root.clone(),
            active_account_file: root.join(".active_account"),
            touched_account_file: root.join(".touched_account"),
            global_factory_dir: base_home.join(".factory"),
            global_sessions_dir: base_home.join(".factory").join("sessions"),
            global_history_file: base_home.join(".factory").join("history.json"),
            global_agents_file: base_home.join(".factory").join("AGENTS.md"),
            global_settings_file: base_home.join(".factory").join("settings.json"),
            global_droids_dir: base_home.join(".factory").join("droids"),
            global_plugins_dir: base_home.join(".factory").join("plugins"),
            global_skills_dir: base_home.join(".factory").join("skills"),
            global_tools_dir: base_home.join(".factory").join("tools"),
            global_certs_dir: base_home.join(".factory").join("certs"),
            global_sounds_dir: base_home.join(".factory").join("sounds"),
            global_snapshots_dir: base_home.join(".factory").join("snapshots"),
            session_pins_file: root.join(".session-account-pins.json"),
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

    fn factory_dir(&self, account: &str) -> PathBuf {
        self.account_home(account).join(".factory")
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
    cdx_wrapper::atomic_write::atomic_write_bytes(path, format!("{value}\n").as_bytes())?;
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
    cdx_wrapper::atomic_write::atomic_write_bytes(
        path,
        format!("{}\n", serde_json::to_string_pretty(&root)?).as_bytes(),
    )?;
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

fn ensure_home(env: &Env, account: &str) -> Result<()> {
    fs::create_dir_all(env.account_home(account))?;
    Ok(())
}

fn shared_sessions_enabled(env: &Env, account: &str) -> bool {
    read_metadata(&env.metadata_file(account)).shared_sessions
}

fn ensure_shared_dir_link(target: &Path, shared: &Path, backup_suffix: &str) -> Result<()> {
    if !shared.exists() {
        return Ok(());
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
                .unwrap_or("dir"),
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

fn ensure_shared_factory(env: &Env, account: &str) -> Result<()> {
    let account_factory = env.factory_dir(account);
    fs::create_dir_all(&account_factory)?;
    fs::create_dir_all(&env.global_factory_dir)?;

    ensure_shared_file_link(
        &account_factory.join("AGENTS.md"),
        &env.global_agents_file,
        "account-local",
    )?;
    ensure_shared_file_link(
        &account_factory.join("settings.json"),
        &env.global_settings_file,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_factory.join("droids"),
        &env.global_droids_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_factory.join("plugins"),
        &env.global_plugins_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_factory.join("skills"),
        &env.global_skills_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_factory.join("tools"),
        &env.global_tools_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_factory.join("certs"),
        &env.global_certs_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_factory.join("sounds"),
        &env.global_sounds_dir,
        "account-local",
    )?;
    ensure_shared_dir_link(
        &account_factory.join("snapshots"),
        &env.global_snapshots_dir,
        "account-local",
    )?;

    if shared_sessions_enabled(env, account) {
        ensure_shared_dir_link(
            &account_factory.join("sessions"),
            &env.global_sessions_dir,
            "account-local",
        )?;
        ensure_shared_file_link(
            &account_factory.join("history.json"),
            &env.global_history_file,
            "account-local",
        )?;
    } else {
        fs::create_dir_all(account_factory.join("sessions"))?;
        let history = account_factory.join("history.json");
        if !history.exists() {
            fs::write(history, "")?;
        }
    }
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
    fs::create_dir_all(home_dir.join(".cache"))?;
    Ok(())
}

fn preferred_interactive_shell() -> Result<String> {
    if which::which("zsh").is_ok() {
        return Ok("zsh".to_string());
    }
    if which::which("bash").is_ok() {
        return Ok("bash".to_string());
    }
    bail!("could not find zsh or bash")
}

fn ensure_account_shell_zdotdir(env: &Env, account: &str) -> Result<PathBuf> {
    let home_dir = env.account_home(account);
    let zdotdir = home_dir.join(".ddx-zdotdir");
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
    let rcfile = home_dir.join(".ddx-bashrc");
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

fn droid_env_command(env: &Env, account: &str) -> Result<Command> {
    let droid = which::which("droid").context("failed to locate droid")?;
    let home_dir = env.account_home(account);
    let mut command = Command::new(droid);
    command.env("HOME", &home_dir);
    command.env("REAL_HOME", &env.base_home);
    command.env(
        "XDG_CONFIG_HOME",
        env::var("DDX_XDG_CONFIG_HOME_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".config").display().to_string()),
    );
    command.env(
        "GH_CONFIG_DIR",
        env::var("DDX_GH_CONFIG_DIR_OVERRIDE")
            .unwrap_or_else(|_| env.base_home.join(".config/gh").display().to_string()),
    );
    command.env(
        "HISTFILE",
        env::var("DDX_HISTFILE_OVERRIDE")
            .unwrap_or_else(|_| home_dir.join(".zsh_history").display().to_string()),
    );
    if let Ok(sock) = env::var("SSH_AUTH_SOCK") {
        command.env("SSH_AUTH_SOCK", sock);
    }
    Ok(command)
}

fn session_root_for_account(env: &Env, account: &str) -> PathBuf {
    if shared_sessions_enabled(env, account) {
        env.global_sessions_dir.clone()
    } else {
        env.factory_dir(account).join("sessions")
    }
}

fn latest_session_marker(session_root: &Path) -> Result<Option<(String, i64)>> {
    if !session_root.exists() {
        return Ok(None);
    }
    let mut best: Option<(String, i64)> = None;
    visit_session_files(session_root, &mut |path| {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let session_id = name
            .strip_suffix(".settings.json")
            .or_else(|| name.strip_suffix(".jsonl"))
            .unwrap_or(name)
            .to_string();
        if session_id.is_empty() {
            return Ok(());
        }
        let mtime = path
            .metadata()?
            .modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        if best.as_ref().is_none_or(|(_, current)| mtime > *current) {
            best = Some((session_id, mtime));
        }
        Ok(())
    })?;
    Ok(best)
}

fn visit_session_files<F>(root: &Path, callback: &mut F) -> Result<()>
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
            visit_session_files(&path, callback)?;
        } else if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && (name.ends_with(".jsonl") || name.ends_with(".settings.json"))
        {
            callback(&path)?;
        }
    }
    Ok(())
}

fn read_session_pins(path: &Path) -> Value {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| Value::Object(Default::default()))
}

fn set_session_pin(env: &Env, session_id: &str, account: &str) -> Result<()> {
    if session_id.is_empty() {
        return Ok(());
    }
    let mut payload = read_session_pins(&env.session_pins_file);
    let object = payload
        .as_object_mut()
        .ok_or_else(|| anyhow!("session pins file is not a JSON object"))?;
    object.insert(
        session_id.to_string(),
        serde_json::json!({
            "account": account,
            "updated_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        }),
    );
    if let Some(parent) = env.session_pins_file.parent() {
        fs::create_dir_all(parent)?;
    }
    cdx_wrapper::atomic_write::atomic_write_bytes(
        &env.session_pins_file,
        format!("{}\n", serde_json::to_string_pretty(&payload)?).as_bytes(),
    )?;
    Ok(())
}

fn get_session_pin(env: &Env, session_id: &str) -> Option<String> {
    let payload = read_session_pins(&env.session_pins_file);
    payload
        .get(session_id)
        .and_then(|entry| entry.get("account"))
        .and_then(Value::as_str)
        .map(|value| value.to_string())
}

fn pin_recent_session_for_account(
    env: &Env,
    account: &str,
    before_marker: Option<(String, i64)>,
    explicit_session_id: Option<&str>,
) -> Result<()> {
    if let Some(explicit_session_id) = explicit_session_id {
        return set_session_pin(env, explicit_session_id, account);
    }
    let session_root = session_root_for_account(env, account);
    let after_marker = latest_session_marker(&session_root)?;
    let touched = match (before_marker, after_marker) {
        (None, Some((after_id, _))) => Some(after_id),
        (Some((before_id, before_ts)), Some((after_id, after_ts)))
            if before_id != after_id || before_ts != after_ts =>
        {
            Some(after_id)
        }
        _ => None,
    };
    if let Some(session_id) = touched {
        set_session_pin(env, &session_id, account)?;
    }
    Ok(())
}

fn read_session_start(path: &Path) -> Result<Option<(String, String, String, i64)>> {
    let text = fs::read_to_string(path).unwrap_or_default();
    let Some(first) = text.lines().next() else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_str::<Value>(first) else {
        return Ok(None);
    };
    if value.get("type").and_then(Value::as_str) != Some("session_start") {
        return Ok(None);
    }
    let session_id = value
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if session_id.is_empty() {
        return Ok(None);
    }
    let title = value
        .get("sessionTitle")
        .or_else(|| value.get("title"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let cwd = value
        .get("cwd")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let mtime = path
        .metadata()?
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    Ok(Some((session_id.to_string(), title, cwd, mtime)))
}

fn resolve_resume_target(env: &Env, target: &str) -> Result<Option<String>> {
    if target.is_empty() {
        return Ok(None);
    }
    let mut rows = Vec::new();
    visit_session_files(&env.global_sessions_dir, &mut |path| {
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            return Ok(());
        }
        if let Some(row) = read_session_start(path)? {
            rows.push(row);
        }
        Ok(())
    })?;
    rows.sort_by_key(|row| std::cmp::Reverse(row.3));
    if let Some(exact) = rows.iter().find(|row| row.0 == target) {
        return Ok(Some(exact.0.clone()));
    }
    let prefix: Vec<_> = rows
        .iter()
        .filter(|row| row.0.starts_with(target))
        .collect();
    if prefix.len() == 1 {
        return Ok(Some(prefix[0].0.clone()));
    }
    let q = target.to_ascii_lowercase();
    let mut title_matches: Vec<_> = rows
        .iter()
        .filter(|row| row.1.to_ascii_lowercase().contains(&q))
        .collect();
    if title_matches.len() == 1 {
        return Ok(Some(title_matches[0].0.clone()));
    }
    if !title_matches.is_empty() {
        title_matches.sort_by_key(|row| std::cmp::Reverse(row.3));
        return Ok(Some(title_matches[0].0.clone()));
    }
    Ok(None)
}

fn resolve_pinned_resume(env: &Env, target: &str) -> Result<Option<(String, String)>> {
    let Some(session_id) = resolve_resume_target(env, target)? else {
        return Ok(None);
    };
    let Some(account) = get_session_pin(env, &session_id) else {
        return Ok(None);
    };
    if resolve_account(env, &account).is_err() {
        return Ok(None);
    }
    Ok(Some((session_id, account)))
}

fn run_droid_command(
    env: &Env,
    account: &str,
    explicit_session_id: Option<&str>,
    remember_active: bool,
    args: &[OsString],
) -> Result<ExitCode> {
    let resolved = resolve_account(env, account)?;
    ensure_home(env, &resolved)?;
    ensure_shared_factory(env, &resolved)?;
    ensure_shared_runtime_home(env, &resolved)?;
    if remember_active {
        set_marker(&env.active_account_file, &resolved)?;
    }
    set_marker(&env.touched_account_file, &resolved)?;
    let before_marker = latest_session_marker(&session_root_for_account(env, &resolved))?;
    let status = droid_env_command(env, &resolved)?.args(args).status()?;
    pin_recent_session_for_account(env, &resolved, before_marker, explicit_session_id)?;
    Ok(exit_code(status.code()))
}

fn pick_account(env: &Env) -> Result<String> {
    let usage_rows = droid_usage_cache_file()
        .map(load_droid_usage)
        .unwrap_or_default();
    let mut rows = Vec::new();
    for account in list_accounts(env)? {
        let meta = read_metadata(&env.metadata_file(&account));
        let root_key = env
            .factory_dir(&account)
            .canonicalize()
            .unwrap_or_else(|_| env.factory_dir(&account));
        let usage = usage_rows
            .get(root_key.to_string_lossy().as_ref())
            .cloned()
            .unwrap_or(Value::Null);
        rows.push((
            account.clone(),
            if meta.label.is_empty() {
                account.clone()
            } else {
                meta.label
            },
            meta.email,
            meta.note,
            if meta.shared_sessions {
                "shared".to_string()
            } else {
                "isolated".to_string()
            },
            if env.auth_file(&account).exists() {
                "yes".to_string()
            } else {
                "no".to_string()
            },
            usage
                .get("subscription")
                .and_then(|sub| sub.get("plan_name"))
                .and_then(Value::as_str)
                .unwrap_or_else(|| {
                    usage
                        .get("quota_status")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                })
                .to_string(),
            usage
                .get("tracked_sessions")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            usage
                .get("native")
                .and_then(|native| native.get("usage_sessions"))
                .and_then(Value::as_i64)
                .unwrap_or(0),
            usage
                .get("proxy")
                .and_then(|proxy| proxy.get("usage_sessions"))
                .and_then(Value::as_i64)
                .unwrap_or(0),
        ));
    }
    if rows.is_empty() {
        bail!("no saved Droid accounts yet");
    }
    eprintln!("Choose a Droid account\n");
    eprintln!(
        "  {:<3} {:<10} {:<9} {:<6} {:<22} {:<6} {:<3} {:<3} note",
        "#", "label", "sharing", "auth", "plan/status", "sess", "n", "p"
    );
    eprintln!(
        "  {:<3} {:<10} {:<9} {:<6} {:<22} {:<6} {:<3} {:<3} --------------------",
        "---",
        "----------",
        "---------",
        "------",
        "----------------------",
        "------",
        "---",
        "---"
    );
    for (idx, row) in rows.iter().enumerate() {
        eprintln!(
            "  {:<3} {:<10} {:<9} {:<6} {:<22} {:<6} {:<3} {:<3} {}",
            format!("{})", idx + 1),
            row.1,
            row.4,
            row.5,
            row.6,
            row.7,
            row.8,
            row.9,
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
    Ok(rows[choice - 1].0.clone())
}

fn run_resume(env: &Env, account: &str, args: Vec<OsString>) -> Result<ExitCode> {
    if args.is_empty() {
        return run_droid_command(env, account, None, true, &[OsString::from("-r")]);
    }
    let target = args[0].to_string_lossy().to_string();
    let resolved = resolve_resume_target(env, &target)?.unwrap_or(target);
    let mut droid_args = vec![OsString::from("-r"), OsString::from(resolved.clone())];
    droid_args.extend_from_slice(&args[1..]);
    run_droid_command(env, account, Some(&resolved), true, &droid_args)
}

fn run_repick_resume(env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let account = pick_account(env)?;
    set_marker(&env.active_account_file, &account)?;
    set_marker(&env.touched_account_file, &account)?;
    run_resume(env, &account, args)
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
        && resolve_account(env, &active).is_ok()
    {
        return run_resume(env, &active, args);
    }
    run_repick_resume(env, args)
}

fn run_panel(env: &Env) -> Result<ExitCode> {
    let account = pick_account(env)?;
    run_droid_command(env, &account, None, true, &[])
}

fn run_sessions(env: &Env) -> Result<ExitCode> {
    let mut files = Vec::new();
    visit_session_files(&env.global_sessions_dir, &mut |path| {
        if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
            files.push(path.to_path_buf());
        }
        Ok(())
    })?;
    files.sort_by(|left, right| {
        let l = left.metadata().and_then(|m| m.modified()).ok();
        let r = right.metadata().and_then(|m| m.modified()).ok();
        r.cmp(&l)
    });
    if files.is_empty() {
        println!("No local Droid sessions saved.");
        return Ok(ExitCode::SUCCESS);
    }

    let pins = read_session_pins(&env.session_pins_file);
    let pin_index = pins.as_object().cloned().unwrap_or_default();
    let mut label_index = std::collections::BTreeMap::new();
    for account in list_accounts(env)? {
        label_index.insert(account.clone(), display_name(env, &account)?);
    }

    let mut latest = String::new();
    for (idx, path) in files.iter().enumerate() {
        let Some((session_id, title, cwd, mtime)) = read_session_start(path)? else {
            continue;
        };
        if idx == 0 {
            latest = session_id.clone();
        }
        let mut badges = Vec::new();
        if session_id == latest {
            badges.push("active");
        }
        let age_days = (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64
            - mtime)
            / 86_400;
        if age_days >= 30 {
            badges.push("old");
        } else if age_days >= 7 {
            badges.push("stale");
        }
        let pinned = pin_index
            .get(&session_id)
            .and_then(|entry| entry.get("account"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let pinned_label = if pinned.is_empty() {
            "-".to_string()
        } else {
            label_index
                .get(pinned)
                .cloned()
                .unwrap_or_else(|| pinned.to_string())
        };
        let badge_text = if badges.is_empty() {
            "-".to_string()
        } else {
            badges.join(",")
        };
        let ts = DateTime::<Local>::from(
            UNIX_EPOCH + std::time::Duration::from_secs(mtime.max(0) as u64),
        )
        .format("%Y-%m-%d %H:%M")
        .to_string();
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            ts,
            session_id,
            if title.is_empty() { "-" } else { &title },
            &badge_text,
            if cwd.is_empty() { "-" } else { &cwd },
            pinned_label
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn set_sharing_mode(env: &Env, account: &str, mode: &str) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    let value = match mode {
        "shared" | "on" | "true" | "yes" | "1" => true,
        "isolated" | "off" | "false" | "no" | "0" => false,
        _ => bail!("usage: droid-account sharing <account> [shared|isolated]"),
    };
    set_metadata_value(env, &resolved, "shared_sessions", Value::Bool(value))?;
    ensure_shared_factory(env, &resolved)?;
    println!("{} sessions for {}", mode, display_name(env, &resolved)?);
    Ok(())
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

fn clone_account(env: &Env, source_account: &str, new_label: &str) -> Result<()> {
    let resolved = resolve_account(env, source_account)?;
    let target = slugify(new_label);
    let target_home = env.account_home(&target);
    if target_home.exists() {
        bail!("target account already exists: {target}");
    }
    fs::create_dir_all(env.factory_dir(&target))?;
    fs::copy(env.auth_file(&resolved), env.auth_file(&target))?;
    let src_meta = env.metadata_file(&resolved);
    if src_meta.exists() {
        fs::copy(src_meta, env.metadata_file(&target))?;
    }
    ensure_shared_factory(env, &target)?;
    ensure_shared_runtime_home(env, &target)?;
    set_metadata_value(env, &target, "label", Value::String(target.clone()))?;
    set_marker(&env.touched_account_file, &target)?;
    Ok(())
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

fn remove_account(env: &Env, account: &str, force: bool) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    if !force
        && !confirm_action(&format!(
            "Remove Droid account {}?",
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
    Ok(())
}

fn logout_account(env: &Env, account: &str) -> Result<()> {
    let resolved = resolve_account(env, account)?;
    let auth = env.auth_file(&resolved);
    if auth.exists() {
        fs::remove_file(auth)?;
    }
    clear_marker_if_matches(&env.active_account_file, &resolved)?;
    clear_marker_if_matches(&env.touched_account_file, &resolved)?;
    Ok(())
}

fn run_shell(env: &Env, account: &str) -> Result<ExitCode> {
    let resolved = resolve_account(env, account)?;
    ensure_home(env, &resolved)?;
    ensure_shared_factory(env, &resolved)?;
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

fn auth_field(auth_path: &Path, field: &str) -> String {
    let Ok(contents) = fs::read_to_string(auth_path) else {
        return String::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&contents) else {
        return String::new();
    };
    value
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn write_metadata(env: &Env, account: &str) -> Result<()> {
    let auth_path = env.auth_file(account);
    let label = account.to_string();
    let email = auth_field(&auth_path, "email");
    let name = auth_field(&auth_path, "name");
    update_metadata_map(&env.metadata_file(account), |object| {
        object.insert("label".to_string(), Value::String(label.clone()));
        object.insert("email".to_string(), Value::String(email.clone()));
        object.insert("name".to_string(), Value::String(name.clone()));
        object
            .entry("shared_sessions".to_string())
            .or_insert(Value::Bool(true));
    })
}

fn detect_label_from_auth(auth_path: &Path) -> String {
    let email = auth_field(auth_path, "email");
    let name = auth_field(auth_path, "name");
    let raw = if !email.is_empty() { email } else { name };
    let slug = slugify(&raw);
    if slug.is_empty() {
        "account".to_string()
    } else {
        slug
    }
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
    bail!("could not find unique account label")
}

fn run_login(env: &Env, requested: Option<&str>) -> Result<ExitCode> {
    fs::create_dir_all(&env.root)?;
    if let Some(requested) = requested {
        let label = slugify(requested);
        let resolved = resolve_account(env, &label).unwrap_or(label);
        ensure_home(env, &resolved)?;
        ensure_shared_factory(env, &resolved)?;
        ensure_shared_runtime_home(env, &resolved)?;
        let exit = run_droid_command(env, &resolved, None, true, &[OsString::from("droid")])?;
        if !env.auth_file(&resolved).exists() {
            bail!("login finished but auth file was not created");
        }
        write_metadata(env, &resolved)?;
        println!("Saved Droid account as: {resolved}");
        return Ok(exit);
    }

    let tmp_name = format!(
        ".pending.{}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    );
    let tmp_home = env.root.join(&tmp_name);
    fs::create_dir_all(env.factory_dir(&tmp_name))?;
    ensure_shared_factory(env, &tmp_name)?;
    ensure_shared_runtime_home(env, &tmp_name)?;
    let mut command = Command::new(which::which("droid")?);
    command.env("HOME", &tmp_home);
    command.env("REAL_HOME", &env.base_home);
    command.env("XDG_CONFIG_HOME", env.base_home.join(".config"));
    command.env("GH_CONFIG_DIR", env.base_home.join(".config/gh"));
    let status = command.status()?;
    let auth = env.auth_file(&tmp_name);
    if !auth.exists() {
        fs::remove_dir_all(&tmp_home).ok();
        return Ok(exit_code(status.code()));
    }
    let label = detect_label_from_auth(&auth);
    let final_label = unique_label(env, &label)?;
    let final_home = env.account_home(&final_label);
    fs::rename(&tmp_home, &final_home)?;
    write_metadata(env, &final_label)?;
    set_marker(&env.active_account_file, &final_label)?;
    set_marker(&env.touched_account_file, &final_label)?;
    println!("Saved Droid account as: {final_label}");
    Ok(exit_code(status.code()))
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
    symlink(src, dst)?;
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

fn exit_code(code: Option<i32>) -> ExitCode {
    match code {
        Some(code) if (0..=255).contains(&code) => ExitCode::from(code as u8),
        Some(_) => ExitCode::from(1),
        None => ExitCode::from(1),
    }
}
