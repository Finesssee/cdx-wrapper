use std::io::IsTerminal;
use std::io::Write;

use anyhow::{Result, bail};
use cdx_wrapper::v2::{
    Env,
    accounts::{Account, discover},
    launch::{ensure_shared_codex, native_codex_exists, run_selected_account_codex_command},
    sessions::{
        analyze_resume_invocation, previous_account_for_session,
        record_session_account as record_session_account_for_target,
    },
};

fn main() -> Result<()> {
    let raw_args = std::env::args().skip(1).collect::<Vec<_>>();
    if matches!(
        raw_args.first().map(String::as_str),
        Some("-h" | "--help" | "help")
    ) {
        print_help();
        return Ok(());
    }

    let env = Env::load();
    ensure_shared_codex(&env)?;
    if !native_codex_exists() {
        bail!("native codex binary not found in PATH");
    }

    let (requested_account, raw_args, yes) = parse_args(raw_args)?;
    let resume = analyze_resume_invocation(&env, raw_args)?;
    let mut codex_args = vec!["resume".to_string()];
    codex_args.extend(resume.codex_args);

    let accounts = discover(&env)?;
    if accounts.is_empty() {
        bail!("no usable codex accounts found");
    }
    let selected = select_account(&env, &accounts, requested_account.as_deref())?;
    warn_if_session_account_differs(&env, resume.session_key.as_deref(), &selected.key, yes)?;
    let code = run_selected_account_codex_command(&env, selected, &codex_args, "cdxr")?;
    if code == 0 {
        record_selected_session_account(&env, resume.session_key.as_deref(), &selected.key)?;
    }
    std::process::exit(code);
}

fn print_help() {
    println!(
        "\
cdxr - resume Codex with a selected cdx account

Usage:
  cdxr [--account <account>] [session-id-or-thread-name] [codex resume args...]
  cdxr --account <account> -- [codex resume args...]
  cdxr --account <account> --yes <session-id-or-thread-name>

Examples:
  cdxr --account personal
  cdxr --account work 019c7714-3b77-74d1-9866-e1f484aae2ab
  cdxr --account personal latest
  CDX_ACCOUNT=work cdxr

Notes:
  cdxr activates the selected account, then runs native `codex resume`.
  Before resume, cdxr verifies the selected account still has a paid Codex plan.
  cdxr uses the wrapper CLI home at ~/.codex-cli, separate from Codex.app ~/.codex.
  If a named session was last resumed with a different account, cdxr asks before continuing.
  Use `cdx list` to see accounts."
    );
}

fn parse_args(args: Vec<String>) -> Result<(Option<String>, Vec<String>, bool)> {
    let mut requested_account = None;
    let mut codex_args = Vec::new();
    let mut yes = false;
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
                    .ok_or_else(|| anyhow::anyhow!(missing_account_value_error()))?;
                requested_account = Some(account);
            }
            value if value.starts_with("--account=") => {
                requested_account = Some(value["--account=".len()..].to_string());
            }
            "--yes" | "-y" => yes = true,
            _ => codex_args.push(arg),
        }
    }
    Ok((requested_account, codex_args, yes))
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
        bail!("{}", unknown_account_error(key, accounts));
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
            "multiple accounts available; pass --account <name>\n  example: cdxr --account <name>\n  accounts: {keys}"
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

fn missing_account_value_error() -> String {
    "--account requires a value\n  example: cdxr --account personal".to_string()
}

fn unknown_account_error(requested: &str, accounts: &[Account]) -> String {
    let keys = accounts
        .iter()
        .map(|account| account.key.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    format!("unknown account: {requested}\n  example: cdxr --account <name>\n  accounts: {keys}")
}

fn warn_if_session_account_differs(
    env: &Env,
    target: Option<&str>,
    selected_account: &str,
    yes: bool,
) -> Result<()> {
    let Some(target) = target else {
        return Ok(());
    };
    let Some(previous) = previous_account_for_session(env, target) else {
        return Ok(());
    };
    if previous == selected_account {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() && !yes {
        bail!(
            "session {target} was last resumed with account {previous}; pass --yes to resume with {selected_account}"
        );
    }
    eprintln!(
        "cdxr: session {target} was last resumed with account {previous}; current account is {selected_account}"
    );
    if yes {
        return Ok(());
    }
    eprint!("Continue? [y/N]: ");
    std::io::stderr().flush()?;
    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    if matches!(input.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        bail!("resume cancelled")
    }
}

fn record_selected_session_account(env: &Env, target: Option<&str>, account: &str) -> Result<()> {
    let Some(target) = target else {
        return Ok(());
    };
    record_session_account_for_target(env, target, account)
}
