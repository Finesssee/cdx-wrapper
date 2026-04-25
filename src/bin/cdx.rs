use std::io::IsTerminal;
use std::io::Write;

use anyhow::{Result, bail};

use cdx_wrapper::v2::{
    Env,
    accounts::{Account, discover_all},
    launch::{ensure_shared_codex, native_codex_exists, run_selected_account_codex},
};

fn main() -> Result<()> {
    let env = Env::load();
    ensure_shared_codex(&env)?;
    if !native_codex_exists() {
        bail!("native codex binary not found in PATH");
    }

    let (requested_account, codex_args) = parse_args(std::env::args().skip(1).collect())?;
    let accounts = discover_all(&env)?;
    if accounts.is_empty() {
        bail!("no usable codex accounts found");
    }
    let selected = select_account(&env, &accounts, requested_account.as_deref())?;
    let code = run_selected_account_codex(&env, selected, &codex_args)?;
    std::process::exit(code);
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
                    .ok_or_else(|| anyhow::anyhow!("--account requires a value"))?;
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
        bail!("multiple accounts available; pass --account <name>. Accounts: {keys}");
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
        .ok_or_else(|| anyhow::anyhow!("invalid account selection"))?;
    Ok(selected)
}
