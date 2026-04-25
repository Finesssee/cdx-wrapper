use std::io::IsTerminal;
use std::io::Write;

use anyhow::{Result, bail};

use cdx_wrapper::v2::{
    Env,
    login::{LoginOptions, run_login},
};

#[derive(Debug, Clone, Default)]
struct CliLoginOptions {
    login: LoginOptions,
    bulk: bool,
}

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
    let options = choose_login_mode(parse_args(raw_args)?)?;
    if options.bulk {
        run_bulk_login(&env, options.login)?;
    } else {
        let result = run_login(&env, options.login)?;
        print_login_result(&result);
    }
    Ok(())
}

fn print_help() {
    println!(
        "\
cdxlogin - capture a Codex login into cdx account storage

Usage:
  cdxlogin [--bulk] [--account <account>] [--browser|--device|--manual-callback] [--replace]
  cdx login [--bulk] [--account <account>] [--browser|--device|--manual-callback] [--replace]
  cdxlogin [--account <account>] -- [native codex login args...]

Options:
  --account <account>      Override the auto-derived cdx account label
  --bulk                   Keep logging accounts in one interactive run
  --browser                Native Codex browser login
  --device, --device-auth  Native Codex device-code login
  --manual-callback        Print auth URL and paste final callback URL
  --fallback-url           Alias for --manual-callback
  --replace                Replace an existing account with a different identity

Examples:
  cdx login
  cdx login --bulk
  cdx login --device
  cdx login --manual-callback
  cdxlogin --account work --replace --browser

Notes:
  By default, cdxlogin derives the saved account label from the logged-in
  Codex identity, usually the email local-part.
  After login, cdxlogin verifies the Codex account/rate-limit plan through
  app-server data. Free-tier accounts are saved as quarantined and not
  activated; unknown-plan accounts are not saved.
  With no login-mode flag in a terminal, cdxlogin shows a small menu."
    );
}

fn choose_login_mode(mut options: CliLoginOptions) -> Result<CliLoginOptions> {
    if options.login.manual_callback
        || !options.login.codex_login_args.is_empty()
        || !std::io::stdin().is_terminal()
    {
        return Ok(options);
    }

    eprintln!("Choose Codex login method:");
    eprintln!("  1) Native browser login");
    eprintln!("  2) Native device-code login");
    eprintln!("  3) Manual callback URL fallback");
    eprint!("Login method [1]: ");
    std::io::stderr().flush()?;

    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    apply_login_mode_selection(&mut options.login, input.trim())?;
    Ok(options)
}

fn run_bulk_login(env: &Env, options: LoginOptions) -> Result<()> {
    if !std::io::stdin().is_terminal() {
        bail!("--bulk requires an interactive terminal");
    }
    loop {
        let result = run_login(env, options.clone())?;
        print_login_result(&result);
        eprint!("Login another account? [y/N]: ");
        std::io::stderr().flush()?;
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        match input.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => continue,
            _ => break,
        }
    }
    Ok(())
}

fn print_login_result(result: &cdx_wrapper::v2::login::LoginResult) {
    if let Some(reason) = &result.quarantined {
        println!(
            "Quarantined account as: {} ({reason}); not activated",
            result.account
        );
    } else if result.created {
        println!("Saved account as: {}", result.account);
    } else {
        println!("Updated account from fresh login: {}", result.account);
    }
}

fn apply_login_mode_selection(options: &mut LoginOptions, selection: &str) -> Result<()> {
    match selection {
        "" | "1" | "browser" | "native" | "native-browser" => Ok(()),
        "2" | "device" | "device-code" | "device-auth" => {
            options.codex_login_args.push("--device".to_string());
            Ok(())
        }
        "3" | "manual" | "manual-callback" | "fallback" | "fallback-url" => {
            options.manual_callback = true;
            Ok(())
        }
        value => bail!("unknown login method: {value}"),
    }
}

fn parse_args(args: Vec<String>) -> Result<CliLoginOptions> {
    let mut account_label = None;
    let mut replace = false;
    let mut manual_callback = false;
    let mut bulk = false;
    let mut codex_login_args = Vec::new();
    let mut iter = args.into_iter().peekable();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--" => {
                codex_login_args.extend(iter);
                break;
            }
            "--account" => {
                account_label = Some(
                    iter.next()
                        .ok_or_else(|| anyhow::anyhow!(missing_account_value_error()))?,
                );
            }
            "--replace" => replace = true,
            "--bulk" => bulk = true,
            "--manual-callback" | "--fallback-url" => manual_callback = true,
            value if value.starts_with("--account=") => {
                account_label = Some(value["--account=".len()..].to_string());
            }
            "--browser" | "--device" | "--device-auth" => {
                codex_login_args.push(arg);
            }
            value if value.starts_with('-') => {
                codex_login_args.push(arg);
            }
            value => {
                if account_label.is_none() {
                    account_label = Some(value.to_string());
                } else {
                    bail!(
                        "unexpected positional argument: {value}\n  example: cdx login --browser"
                    );
                }
            }
        }
    }
    if manual_callback && !codex_login_args.is_empty() {
        bail!(
            "--manual-callback cannot be combined with native codex login flags\n  example: cdx login --manual-callback"
        );
    }
    if bulk && account_label.is_some() {
        bail!("--bulk derives each account label automatically; do not combine it with --account");
    }
    Ok(CliLoginOptions {
        login: LoginOptions {
            account_label,
            replace,
            manual_callback,
            codex_login_args,
        },
        bulk,
    })
}

fn missing_account_value_error() -> String {
    "--account requires a value\n  example: cdx login --account work --browser".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_accepts_legacy_positional_account() {
        let options = parse_args(vec!["alice".to_string(), "--browser".to_string()]).unwrap();
        assert_eq!(options.login.account_label.as_deref(), Some("alice"));
        assert!(!options.login.manual_callback);
        assert_eq!(options.login.codex_login_args, vec!["--browser"]);
        assert!(!options.bulk);
    }

    #[test]
    fn parse_args_passes_native_args_after_separator() {
        let options = parse_args(vec![
            "--account".to_string(),
            "alice".to_string(),
            "--".to_string(),
            "--experimental".to_string(),
        ])
        .unwrap();
        assert_eq!(options.login.account_label.as_deref(), Some("alice"));
        assert_eq!(options.login.codex_login_args, vec!["--experimental"]);
    }

    #[test]
    fn parse_args_accepts_manual_callback_aliases() {
        let options = parse_args(vec![
            "--account".to_string(),
            "alice".to_string(),
            "--fallback-url".to_string(),
        ])
        .unwrap();
        assert_eq!(options.login.account_label.as_deref(), Some("alice"));
        assert!(options.login.manual_callback);
        assert!(options.login.codex_login_args.is_empty());
    }

    #[test]
    fn parse_args_rejects_manual_callback_with_native_flags() {
        let result = parse_args(vec![
            "--account".to_string(),
            "alice".to_string(),
            "--manual-callback".to_string(),
            "--device".to_string(),
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn parse_args_accepts_bulk_without_account_override() {
        let options = parse_args(vec!["--bulk".to_string(), "--device".to_string()]).unwrap();
        assert!(options.bulk);
        assert!(options.login.account_label.is_none());
        assert_eq!(options.login.codex_login_args, vec!["--device"]);
    }

    #[test]
    fn parse_args_rejects_bulk_with_account_override() {
        let result = parse_args(vec![
            "--bulk".to_string(),
            "--account".to_string(),
            "alice".to_string(),
        ]);
        assert!(result.is_err());
    }

    #[test]
    fn apply_login_mode_selection_defaults_to_native_browser() {
        let mut options = LoginOptions::default();
        apply_login_mode_selection(&mut options, "").unwrap();
        assert!(!options.manual_callback);
        assert!(options.codex_login_args.is_empty());
    }

    #[test]
    fn apply_login_mode_selection_can_choose_device() {
        let mut options = LoginOptions::default();
        apply_login_mode_selection(&mut options, "2").unwrap();
        assert!(!options.manual_callback);
        assert_eq!(options.codex_login_args, vec!["--device"]);
    }

    #[test]
    fn apply_login_mode_selection_can_choose_manual_callback() {
        let mut options = LoginOptions::default();
        apply_login_mode_selection(&mut options, "3").unwrap();
        assert!(options.manual_callback);
        assert!(options.codex_login_args.is_empty());
    }
}
