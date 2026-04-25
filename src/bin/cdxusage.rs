use anyhow::Result;
use cdx_wrapper::v2::{Env, usage::run_active_usage};

fn main() -> Result<()> {
    let json = std::env::args().skip(1).any(|arg| arg == "--json");
    let env = Env::load();
    let code = run_active_usage(&env, json)?;
    std::process::exit(code);
}
