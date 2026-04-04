use anyhow::{Result, bail};

use cdx_wrapper::v2::{
    Env,
    accounts::discover,
    cliproxy::load_snapshot,
    launch::{activate_account, ensure_shared_codex, native_codex_exists, run_codex},
    selector::{build_candidates, select_account},
    sessions::resolve_target,
};

fn main() -> Result<()> {
    let env = Env::load();
    ensure_shared_codex(&env)?;
    if !native_codex_exists() {
        bail!("native codex binary not found in PATH");
    }

    let raw_args = std::env::args().skip(1).collect::<Vec<_>>();
    let mut codex_args = vec!["resume".to_string()];
    if let Some(first) = raw_args.first() {
        if !first.starts_with('-') {
            let resolved = resolve_target(&env, first)?;
            if resolved.is_empty() {
                if is_full_session_id(first) {
                    bail!("unknown session id: {first}");
                }
                codex_args.push(first.clone());
            } else {
                codex_args.push(resolved);
            }
            codex_args.extend_from_slice(&raw_args[1..]);
        } else {
            codex_args.extend(raw_args);
        }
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
    let code = run_codex(&env, &codex_args)?;
    std::process::exit(code);
}

fn is_full_session_id(target: &str) -> bool {
    regex::Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
        .expect("valid full session id regex")
        .is_match(target)
}
