use anyhow::Result;
use cdx_wrapper::v2::{Env, usage::run_active_usage};

fn main() -> Result<()> {
    let json = parse_args(std::env::args().skip(1).collect())?;
    let env = Env::load();
    let code = run_active_usage(&env, json)?;
    std::process::exit(code);
}

fn parse_args(args: Vec<String>) -> Result<bool> {
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" | "help" => {
                print_help();
                std::process::exit(0);
            }
            "--json" => json = true,
            value => {
                anyhow::bail!(
                    "unknown argument: {value}\n  example: cdx usage --json\n  help: cdx usage --help"
                );
            }
        }
    }
    Ok(json)
}

fn print_help() {
    println!(
        "\
cdxusage - read active-account Codex usage

Usage:
  cdxusage [--json]
  cdx usage [--json]

Options:
  --json   Print the cached structured usage snapshot as JSON

Examples:
  cdx usage
  cdx usage --json
  cdx use personal && cdx usage --json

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
        assert!(parse_args(args(&["--json"])).unwrap());
    }

    #[test]
    fn parse_args_rejects_unknown_arg() {
        assert!(parse_args(args(&["--pretty"])).is_err());
    }
}
