use anyhow::{Result, bail};

use cdx_wrapper::v2::{
    Env,
    accounts::discover_native,
    activity::record_account_touch,
    cliproxy::load_snapshot,
    launch::{
        activate_account, ensure_shared_codex, native_codex_exists, run_codex,
        should_track_session_activity,
    },
    selector::{build_candidates, select_account},
    sessions::{latest_marker_fast, pin_recent_session_for_account},
};

fn main() -> Result<()> {
    let env = Env::load();
    ensure_shared_codex(&env)?;
    if !native_codex_exists() {
        bail!("native codex binary not found in PATH");
    }

    let accounts = discover_native(&env)?;
    if accounts.is_empty() {
        bail!("no usable codex accounts found");
    }
    let snapshot = load_snapshot(&env)?;
    let candidates = build_candidates(&env, accounts, &snapshot);
    let selected = select_account(&env, &candidates)?
        .ok_or_else(|| anyhow::anyhow!("no selectable account available"))?;
    activate_account(&env, &selected.account)?;
    record_account_touch(&env, &selected.account.key)?;
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let track_session_activity = should_track_session_activity(&args);
    let before_marker = if track_session_activity {
        latest_marker_fast(&env)?
    } else {
        None
    };
    let code = run_codex(
        &env,
        &selected.account.key,
        &args,
        before_marker.clone(),
        None,
    )?;
    if track_session_activity {
        pin_recent_session_for_account(&env, &selected.account.key, before_marker, None)?;
    }
    std::process::exit(code);
}
