use anyhow::Result;
use cdx_wrapper::v2::{
    Env,
    usage::{run_active_usage, run_all_usage},
};

fn main() -> Result<()> {
    let options = parse_args(std::env::args().skip(1).collect())?;
    let env = Env::load();
    let code = if options.all {
        run_all_usage(&env, options.json)?
    } else {
        run_active_usage(&env, options.json)?
    };
    std::process::exit(code);
}

#[derive(Debug, Default, PartialEq, Eq)]
struct UsageOptions {
    json: bool,
    all: bool,
}

fn parse_args(args: Vec<String>) -> Result<UsageOptions> {
    let mut options = UsageOptions::default();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_help();
                std::process::exit(0);
            }
            "--json" => options.json = true,
            "--all" => options.all = true,
            value => {
                anyhow::bail!(
                    "unknown argument: {value}\n  example: cdx usage --json\n  help: cdx usage --help"
                );
            }
        }
    }
    Ok(options)
}

fn print_help() {
    println!(
        "\
cdxusage - read active-account Codex usage

Usage:
  cdxusage [--json] [--all]
  cdx usage [--json] [--all]

Options:
  --json   Print structured usage as JSON
  --all    Check every usable account and restore the active account after

Examples:
  cdx usage
  cdx usage --json
  cdx usage --all
  cdx usage --all --json
  cdx use personal && cdx usage --json
  cdx status --json

Notes:
  Uses the active cdx account. Run `cdx use <account>` or
  `cdx --account <account>` first when no active account exists.
  Prefers Codex app-server RPC account/rateLimits/read and falls back to
  /status text only when structured RPC fails."
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn parse_args_accepts_json() {
        assert_eq!(
            parse_args(args(&["--json"])).unwrap(),
            UsageOptions {
                json: true,
                all: false
            }
        );
    }

    #[test]
    fn parse_args_accepts_all_json() {
        assert_eq!(
            parse_args(args(&["--all", "--json"])).unwrap(),
            UsageOptions {
                json: true,
                all: true
            }
        );
    }

    #[test]
    fn parse_args_rejects_unknown_arg() {
        assert!(parse_args(args(&["--pretty"])).is_err());
    }
}
