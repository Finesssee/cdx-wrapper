use anyhow::{Result, bail};

use cdx_wrapper::v2::{
    Env,
    accounts::discover,
    cliproxy::load_snapshot,
    launch::{activate_account, ensure_shared_codex, native_codex_exists, run_codex},
    selector::{build_candidates, select_account},
};

fn main() -> Result<()> {
    let env = Env::load();
    ensure_shared_codex(&env)?;
    if !native_codex_exists() {
        bail!("native codex binary not found in PATH");
    }

    let accounts = discover(&env)?;
    if accounts.is_empty() {
        bail!("no usable codex accounts found");
    }
    let snapshot = load_snapshot(&env)?;
    let candidates = build_candidates(accounts, &snapshot);
    let selected = select_account(&env, &candidates)?
        .ok_or_else(|| anyhow::anyhow!("no selectable account available"))?;
    activate_account(&env, &selected.account)?;
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let code = run_codex(&env, &args)?;
    std::process::exit(code);
}
