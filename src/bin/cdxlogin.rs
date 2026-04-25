use anyhow::{Result, bail};

use cdx_wrapper::v2::{
    Env,
    login::{LoginOptions, run_login},
};

fn main() -> Result<()> {
    let env = Env::load();
    let options = parse_args(std::env::args().skip(1).collect())?;
    let result = run_login(&env, options)?;
    if result.created {
        println!("Saved account as: {}", result.account);
    } else {
        println!("Updated account from fresh login: {}", result.account);
    }
    Ok(())
}

fn parse_args(args: Vec<String>) -> Result<LoginOptions> {
    let mut account_label = None;
    let mut replace = false;
    let mut manual_callback = false;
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
                        .ok_or_else(|| anyhow::anyhow!("--account requires a value"))?,
                );
            }
            "--replace" => replace = true,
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
                    bail!("unexpected positional argument: {value}");
                }
            }
        }
    }
    if manual_callback && !codex_login_args.is_empty() {
        bail!("--manual-callback cannot be combined with native codex login flags");
    }
    Ok(LoginOptions {
        account_label,
        replace,
        manual_callback,
        codex_login_args,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_accepts_legacy_positional_account() {
        let options = parse_args(vec!["alice".to_string(), "--browser".to_string()]).unwrap();
        assert_eq!(options.account_label.as_deref(), Some("alice"));
        assert!(!options.manual_callback);
        assert_eq!(options.codex_login_args, vec!["--browser"]);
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
        assert_eq!(options.account_label.as_deref(), Some("alice"));
        assert_eq!(options.codex_login_args, vec!["--experimental"]);
    }

    #[test]
    fn parse_args_accepts_manual_callback_aliases() {
        let options = parse_args(vec![
            "--account".to_string(),
            "alice".to_string(),
            "--fallback-url".to_string(),
        ])
        .unwrap();
        assert_eq!(options.account_label.as_deref(), Some("alice"));
        assert!(options.manual_callback);
        assert!(options.codex_login_args.is_empty());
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
}
