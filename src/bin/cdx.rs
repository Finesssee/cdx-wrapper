use std::io::IsTerminal;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};

use cdx_wrapper::v2::{
    Env,
    accounts::{Account, discover, discover_all},
    doctor,
    launch::{
        activate_account, ensure_shared_codex, native_codex_exists, run_selected_account_codex,
    },
};

fn main() -> Result<()> {
    let raw_args = std::env::args().skip(1).collect::<Vec<_>>();
    if let Some(code) = run_cdx_subcommand(&raw_args)? {
        std::process::exit(code);
    }

    let env = Env::load();
    ensure_shared_codex(&env)?;
    if !native_codex_exists() {
        bail!("native codex binary not found in PATH");
    }

    let (requested_account, codex_args) = parse_args(raw_args)?;
    let accounts = discover(&env)?;
    if accounts.is_empty() {
        bail!("no usable codex accounts found");
    }
    let selected = select_account(&env, &accounts, requested_account.as_deref())?;
    let code = run_selected_account_codex(&env, selected, &codex_args)?;
    std::process::exit(code);
}

fn run_cdx_subcommand(args: &[String]) -> Result<Option<i32>> {
    if matches!(
        args.first().map(String::as_str),
        Some("-h" | "--help" | "help")
    ) {
        print_cdx_help();
        return Ok(Some(0));
    }
    let Some((binary, forwarded)) = cdx_subcommand_helper(args) else {
        return Ok(None);
    };
    if binary == "cdx-removed-account-alias" {
        bail!(
            "`cdx account ...` has been removed; use `cdx list`, `cdx active`, or `cdx use <account>`"
        );
    }
    if binary == "cdx-list" {
        let options = parse_list_args(&forwarded)?;
        let env = Env::load();
        return run_list(&env, &options).map(Some);
    }
    if binary == "cdx-active" {
        let options = parse_active_args(&forwarded)?;
        let env = Env::load();
        return run_active(&env, &options).map(Some);
    }
    if binary == "cdx-use" {
        let options = parse_use_args(&forwarded)?;
        let env = Env::load();
        return run_use(&env, &options).map(Some);
    }
    if binary == "cdx-doctor" {
        let json = parse_doctor_args(&forwarded)?;
        let env = Env::load();
        return doctor::run_doctor(&env, json).map(Some);
    }
    let status = run_helper(binary, &forwarded)?;
    Ok(Some(exit_code(status.code())))
}

fn print_cdx_help() {
    println!(
        "\
cdx - Codex account wrapper

Usage:
  cdx [--account <account>] [--] [codex args...]
  cdx login [--bulk] [--account <account>] [--browser|--device|--manual-callback]
  cdx usage [--json]
  cdx list
  cdx active
  cdx use <account>
  cdx migrate
  cdx doctor [--json]
  cdx install [options]
  cdx uninstall [options]

Examples:
  cdx login
  cdx login --manual-callback
  cdx --account personal
  cdx --account work -- --help
  cdx usage --json
  cdxr --account personal <session-id-or-thread-name>

Notes:
  cdx stores wrapper CLI runtime state under ~/.codex-cli so Codex.app keeps its own ~/.codex auth.
  Before launch, cdx verifies the selected account still has a paid Codex plan.
  Use `cdx <subcommand> --help` for subcommand-specific examples.
  Use `cdx -- --help` to pass --help through to native Codex."
    );
}

fn cdx_subcommand_helper(args: &[String]) -> Option<(&'static str, Vec<String>)> {
    let first = args.first().map(String::as_str)?;
    if first == "--" || first.starts_with('-') {
        return None;
    }

    match first {
        "account" | "accounts" => Some(("cdx-removed-account-alias", args.to_vec())),
        "login" => Some(("cdxlogin", args[1..].to_vec())),
        "usage" | "status" => Some(("cdxusage", args[1..].to_vec())),
        "doctor" => Some(("cdx-doctor", args[1..].to_vec())),
        "list" => Some(("cdx-list", args[1..].to_vec())),
        "active" => Some(("cdx-active", args[1..].to_vec())),
        "use" => Some(("cdx-use", args[1..].to_vec())),
        "migrate" | "install" | "uninstall" | "resolve" | "touched" | "last" | "rename" => {
            Some(("codex-account", args.to_vec()))
        }
        _ => None,
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ListOptions {
    json: bool,
    all: bool,
}

fn parse_list_args(args: &[String]) -> Result<ListOptions> {
    let mut options = ListOptions::default();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_list_help();
                std::process::exit(0);
            }
            "--json" => options.json = true,
            "--all" => options.all = true,
            value => {
                bail!("unknown argument: {value}\n  example: cdx list\n  help: cdx list --help")
            }
        }
    }
    Ok(options)
}

fn print_list_help() {
    println!(
        "\
cdx list - show saved cdx accounts

Usage:
  cdx list [--json] [--all]

Options:
  --json  Output machine-readable account rows
  --all   Include quarantined, free-tier, and imported saved accounts"
    );
}

fn run_list(env: &Env, options: &ListOptions) -> Result<i32> {
    let accounts = if options.all {
        discover_all(env)?
    } else {
        discover(env)?
    };
    let active = read_marker(env, ".active_account");
    let touched = read_marker(env, ".touched_account");
    let rows = accounts
        .iter()
        .map(|account| list_row(account, active.as_deref(), touched.as_deref()))
        .collect::<Vec<_>>();
    if options.json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
    } else {
        print_list_rows(&rows);
    }
    Ok(0)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ActiveOptions {
    json: bool,
}

fn parse_active_args(args: &[String]) -> Result<ActiveOptions> {
    let mut options = ActiveOptions::default();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_active_help();
                std::process::exit(0);
            }
            "--json" => options.json = true,
            value => {
                bail!("unknown argument: {value}\n  example: cdx active\n  help: cdx active --help")
            }
        }
    }
    Ok(options)
}

fn print_active_help() {
    println!(
        "\
cdx active - show the active cdx account

Usage:
  cdx active [--json]

Options:
  --json  Output the active account row as JSON"
    );
}

fn run_active(env: &Env, options: &ActiveOptions) -> Result<i32> {
    let active = read_marker(env, ".active_account").ok_or_else(|| {
        anyhow::anyhow!(
            "no active cdx account recorded\n  run: cdx list\n  then: cdx use <account>"
        )
    })?;
    if options.json {
        let accounts = discover_all(env)?;
        let touched = read_marker(env, ".touched_account");
        if let Some(account) = find_account(&accounts, &active) {
            println!(
                "{}",
                serde_json::to_string_pretty(&list_row(
                    account,
                    Some(active.as_str()),
                    touched.as_deref()
                ))?
            );
        } else {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "account": active,
                    "state": "missing"
                }))?
            );
        }
    } else {
        println!("{active}");
    }
    Ok(0)
}

#[derive(Debug, PartialEq, Eq)]
struct UseOptions {
    account: String,
    json: bool,
}

fn parse_use_args(args: &[String]) -> Result<UseOptions> {
    let mut account = None;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_use_help();
                std::process::exit(0);
            }
            "--json" => json = true,
            value if value.starts_with('-') => bail!(
                "unknown argument: {value}\n  example: cdx use personal\n  help: cdx use --help"
            ),
            value => {
                if account.is_some() {
                    bail!("unexpected extra account: {value}\n  example: cdx use personal");
                }
                account = Some(value.to_string());
            }
        }
    }
    let account =
        account.ok_or_else(|| anyhow::anyhow!("missing account\n  example: cdx use personal"))?;
    Ok(UseOptions { account, json })
}

fn print_use_help() {
    println!(
        "\
cdx use - activate a saved cdx account

Usage:
  cdx use <account> [--json]

Options:
  --json  Output the activated account row as JSON"
    );
}

fn run_use(env: &Env, options: &UseOptions) -> Result<i32> {
    ensure_shared_codex(env)?;
    let accounts = discover(env)?;
    let account = match find_account(&accounts, &options.account) {
        Some(account) => account,
        None => {
            let all_accounts = discover_all(env)?;
            if let Some(account) = find_account(&all_accounts, &options.account) {
                bail!(
                    "account {} is not usable ({})\n  run: cdx list --all",
                    options.account,
                    list_row(account, None, None).state
                );
            }
            bail!(
                "{}",
                unknown_account_error("cdx use", &options.account, &accounts)
            );
        }
    };
    activate_account(env, account)?;
    let active = read_marker(env, ".active_account");
    let touched = read_marker(env, ".touched_account");
    let row = list_row(account, active.as_deref(), touched.as_deref());
    if options.json {
        println!("{}", serde_json::to_string_pretty(&row)?);
    } else {
        println!("Active account set to: {}", account.key);
    }
    Ok(0)
}

#[derive(Debug, serde::Serialize)]
struct ListRow {
    account: String,
    email: String,
    plan: String,
    state: String,
    markers: Vec<String>,
    last_plan_seen_at: String,
}

fn list_row(account: &Account, active: Option<&str>, touched: Option<&str>) -> ListRow {
    let metadata = &account.metadata;
    let quarantine_reason = metadata.quarantine_reason.trim();
    let plan = if metadata.lane_key.trim().is_empty() {
        "unknown"
    } else {
        metadata.lane_key.trim()
    }
    .to_string();
    let mut markers = Vec::new();
    if active == Some(account.key.as_str()) {
        markers.push("active".to_string());
    }
    if touched == Some(account.key.as_str()) {
        markers.push("touched".to_string());
    }
    let state = if !quarantine_reason.is_empty() {
        format!("quarantined:{quarantine_reason}")
    } else if plan == "free" {
        "free".to_string()
    } else if !metadata.imported_from.trim().is_empty()
        || matches!(
            metadata.auth_source.trim().to_ascii_lowercase().as_str(),
            "cliproxy_import" | "bootstrap_import"
        )
    {
        "imported".to_string()
    } else {
        "usable".to_string()
    };
    ListRow {
        account: account.key.clone(),
        email: metadata.email.trim().to_string(),
        plan,
        state,
        markers,
        last_plan_seen_at: metadata.last_plan_seen_at.trim().to_string(),
    }
}

fn print_list_rows(rows: &[ListRow]) {
    if rows.is_empty() {
        println!("No usable cdx accounts found.");
        println!(
            "Run `cdx login` to add one, or `cdx list --all` to include quarantined accounts."
        );
        return;
    }
    println!(
        "{:<24}  {:<32}  {:<10}  {:<28}  markers",
        "account", "email", "plan", "state"
    );
    for row in rows {
        println!(
            "{:<24}  {:<32}  {:<10}  {:<28}  {}",
            row.account,
            empty_dash(&row.email),
            empty_dash(&row.plan),
            row.state,
            if row.markers.is_empty() {
                "-".to_string()
            } else {
                row.markers.join(",")
            }
        );
    }
}

fn empty_dash(value: &str) -> &str {
    if value.trim().is_empty() { "-" } else { value }
}

fn read_marker(env: &Env, marker: &str) -> Option<String> {
    std::fs::read_to_string(env.accounts_root.join(marker))
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn parse_doctor_args(args: &[String]) -> Result<bool> {
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_doctor_help();
                std::process::exit(0);
            }
            "--json" => json = true,
            value => bail!(
                "unknown argument: {value}\n  example: cdx doctor --json\n  help: cdx doctor --help"
            ),
        }
    }
    Ok(json)
}

fn print_doctor_help() {
    println!(
        "\
cdx doctor - check shared-auth wrapper state

Usage:
  cdx doctor [--json]

Checks:
  active account marker
  shared ~/.codex-cli/auth.json presence
  shared auth matches the active account snapshot
  cdx lock status
  usage cache identity
  live token validity through Codex app-server RPC"
    );
}

fn run_helper(binary: &str, args: &[String]) -> Result<std::process::ExitStatus> {
    let helper = resolve_helper_binary(binary)?;
    Command::new(&helper)
        .args(args)
        .status()
        .with_context(|| format!("failed to launch {}", helper.display()))
}

fn resolve_helper_binary(binary: &str) -> Result<PathBuf> {
    if binary == "codex-account"
        && let Ok(value) = std::env::var("CDX_CODEX_ACCOUNT_BIN")
    {
        let path = PathBuf::from(value);
        if path.exists() {
            return Ok(path);
        }
    }
    let name = binary_name(binary);
    if let Ok(current) = std::env::current_exe() {
        if let Some(dir) = current.parent() {
            let sibling = dir.join(&name);
            if sibling.exists() {
                return Ok(sibling);
            }
        }
    }
    which::which(&name).with_context(|| format!("failed to locate {name}"))
}

fn binary_name(binary: &str) -> String {
    if cfg!(windows) {
        format!("{binary}.exe")
    } else {
        binary.to_string()
    }
}

fn exit_code(code: Option<i32>) -> i32 {
    match code {
        Some(code) if (0..=255).contains(&code) => code,
        Some(_) => 1,
        None => 1,
    }
}

fn parse_args(args: Vec<String>) -> Result<(Option<String>, Vec<String>)> {
    let mut requested_account = None;
    let mut codex_args = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--" => {
                codex_args.extend(iter);
                break;
            }
            "--account" => {
                let account = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!(missing_account_value_error("cdx")))?;
                requested_account = Some(account);
            }
            value if value.starts_with("--account=") => {
                requested_account = Some(value["--account=".len()..].to_string());
            }
            _ => codex_args.push(arg),
        }
    }
    Ok((requested_account, codex_args))
}

fn select_account<'a>(
    env: &Env,
    accounts: &'a [Account],
    requested_account: Option<&str>,
) -> Result<&'a Account> {
    if let Some(key) = requested_account {
        if let Some(account) = find_account(accounts, key) {
            return Ok(account);
        }
        bail!("{}", unknown_account_error("cdx", key, accounts));
    }
    if let Ok(key) = std::env::var("CDX_ACCOUNT") {
        if let Some(account) = find_account(accounts, key.trim()) {
            return Ok(account);
        }
    }
    for marker in [".active_account", ".touched_account"] {
        if let Some(account) = std::fs::read_to_string(env.accounts_root.join(marker))
            .ok()
            .and_then(|value| find_account(accounts, value.trim()))
        {
            return Ok(account);
        }
    }
    if accounts.len() == 1 {
        return Ok(&accounts[0]);
    }
    prompt_for_account(accounts)
}

fn find_account<'a>(accounts: &'a [Account], key: &str) -> Option<&'a Account> {
    accounts.iter().find(|account| account.key == key)
}

fn prompt_for_account(accounts: &[Account]) -> Result<&Account> {
    if !std::io::stdin().is_terminal() {
        let keys = accounts
            .iter()
            .map(|account| account.key.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        bail!(
            "multiple accounts available; pass --account <name>\n  example: cdx --account <name>\n  accounts: {keys}"
        );
    }
    eprintln!("Select Codex account:");
    for (index, account) in accounts.iter().enumerate() {
        eprintln!("  {}) {}", index + 1, account.key);
    }
    eprint!("Account number: ");
    std::io::stderr().flush()?;
    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    let selected = input
        .trim()
        .parse::<usize>()
        .ok()
        .and_then(|index| accounts.get(index.saturating_sub(1)))
        .ok_or_else(|| {
            anyhow::anyhow!("invalid account selection; enter a number from the list")
        })?;
    Ok(selected)
}

fn missing_account_value_error(command: &str) -> String {
    format!("--account requires a value\n  example: {command} --account personal")
}

fn unknown_account_error(command: &str, requested: &str, accounts: &[Account]) -> String {
    let keys = accounts
        .iter()
        .map(|account| account.key.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "unknown account: {requested}\n  example: {command} --account <name>\n  accounts: {keys}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn cdx_management_commands_route_to_account_helper() {
        assert_eq!(
            cdx_subcommand_helper(&args(&["list"])),
            Some(("cdx-list", args(&[])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["active"])),
            Some(("cdx-active", args(&[])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["use", "alice"])),
            Some(("cdx-use", args(&["alice"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["migrate"])),
            Some(("codex-account", args(&["migrate"])))
        );
    }

    #[test]
    fn cdx_list_args_parse_native_options() {
        assert_eq!(
            parse_list_args(&args(&["--json", "--all"])).unwrap(),
            ListOptions {
                json: true,
                all: true
            }
        );
        assert!(parse_list_args(&args(&["--old-quota"])).is_err());
    }

    #[test]
    fn cdx_active_args_parse_native_options() {
        assert_eq!(
            parse_active_args(&args(&["--json"])).unwrap(),
            ActiveOptions { json: true }
        );
        assert!(parse_active_args(&args(&["--old-helper"])).is_err());
    }

    #[test]
    fn cdx_use_args_parse_native_options() {
        assert_eq!(
            parse_use_args(&args(&["alice", "--json"])).unwrap(),
            UseOptions {
                account: "alice".to_string(),
                json: true
            }
        );
        assert!(parse_use_args(&args(&[])).is_err());
        assert!(parse_use_args(&args(&["alice", "bob"])).is_err());
    }

    #[test]
    fn cdx_doctor_routes_to_native_v2_doctor() {
        assert_eq!(
            cdx_subcommand_helper(&args(&["doctor", "--json"])),
            Some(("cdx-doctor", args(&["--json"])))
        );
    }

    #[test]
    fn cdx_login_and_usage_route_to_dedicated_helpers() {
        assert_eq!(
            cdx_subcommand_helper(&args(&["login", "--account", "work"])),
            Some(("cdxlogin", args(&["--account", "work"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["usage", "--json"])),
            Some(("cdxusage", args(&["--json"])))
        );
    }

    #[test]
    fn cdx_native_codex_args_do_not_route_to_helpers() {
        assert_eq!(cdx_subcommand_helper(&args(&["exec", "echo hi"])), None);
        assert_eq!(cdx_subcommand_helper(&args(&["--", "list"])), None);
        assert_eq!(cdx_subcommand_helper(&args(&["--account", "work"])), None);
        assert_eq!(
            cdx_subcommand_helper(&args(&["account", "list"])),
            Some(("cdx-removed-account-alias", args(&["account", "list"])))
        );
        assert_eq!(
            cdx_subcommand_helper(&args(&["accounts"])),
            Some(("cdx-removed-account-alias", args(&["accounts"])))
        );
    }

    #[test]
    fn cdx_help_is_handled_before_native_launch() {
        assert!(matches!(
            run_cdx_subcommand(&args(&["--help"])),
            Ok(Some(0))
        ));
    }
}
