use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, anyhow, bail};
use cdx_wrapper::{ShellKind, codex_shell_init, default_base_home};
use chrono::{DateTime, Local, Utc};
use clap::{CommandFactory, Parser, Subcommand};
use serde::Serialize;
use serde_json::Value;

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
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

#[derive(Clone, Debug)]
struct Env {
    base_home: PathBuf,
    root: PathBuf,
    global_sessions_dir: PathBuf,
    active_account_file: PathBuf,
    legacy_last_account_file: PathBuf,
    touched_account_file: PathBuf,
}

#[derive(Clone, Debug, Default)]
struct Metadata {
    label: String,
    email: String,
    note: String,
    favorite: bool,
    last_used_machine: String,
    last_used_at: String,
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
        Some(Commands::External(args)) => fallback_to_legacy(&env, args),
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
            global_sessions_dir: global_codex_dir.join("sessions"),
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
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, format!("{}\n", serde_json::to_string_pretty(&root)?))?;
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

fn session_summary(env: &Env) -> Result<(usize, String)> {
    if !env.global_sessions_dir.exists() {
        return Ok((0, String::new()));
    }
    let mut count = 0usize;
    let mut latest: Option<std::time::SystemTime> = None;
    visit_jsonl_files(&env.global_sessions_dir, &mut |path| {
        count += 1;
        if let Ok(meta) = path.metadata() {
            if let Ok(mtime) = meta.modified() {
                latest = latest.map(|current| current.max(mtime)).or(Some(mtime));
            }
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

fn fallback_to_legacy(_env: &Env, args: Vec<OsString>) -> Result<ExitCode> {
    let legacy = legacy_wrapper_path()?
        .ok_or_else(|| anyhow!("legacy codex-account script not found for fallback"))?;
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
    if let Ok(shell) = env::var("SHELL") {
        if let Some(name) = Path::new(&shell).file_name().and_then(|name| name.to_str()) {
            return ShellKind::parse(name);
        }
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
    if !path.exists() && !path.symlink_metadata().is_ok() {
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
