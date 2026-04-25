//! Thin CLI-surface tests for the `codex-account` binary.
//!
//! These only exercise surfaces that don't require a real `codex` binary or a
//! populated account store: `--help`, `shell-init <shell>`, and version flags.
//! They catch breakage of the public CLI surface (renamed flags, removed
//! subcommands, broken clap definitions) without spinning up real state.

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;

fn bin() -> Command {
    Command::cargo_bin("codex-account").expect("codex-account binary")
}

#[test]
fn help_lists_core_subcommands() {
    bin()
        .arg("--help")
        .assert()
        .success()
        .stdout(contains("shell-init"))
        .stdout(contains("install"))
        .stdout(contains("uninstall"))
        .stdout(contains("active"))
        .stdout(contains("doctor"))
        .stdout(contains("migrate"));
}

#[test]
fn help_hides_legacy_control_plane_subcommands() {
    let hidden = [
        "panel",
        "quota",
        "usage",
        "mcp-status",
        "cleanup",
        "smart-resume",
        "sessions",
        "login",
        "app-server-usage",
        "import-cliproxy",
    ];
    let mut assertion = bin().arg("--help").assert().success();
    for command in hidden {
        assertion = assertion.stdout(contains(command).not());
    }
}

#[test]
fn shell_init_bash_leaves_native_codex_alone() {
    bin()
        .args(["shell-init", "bash"])
        .assert()
        .success()
        .stdout(contains("Native `codex` is intentionally left untouched"));
}

#[test]
fn shell_init_zsh_matches_bash_shape() {
    let bash = bin().args(["shell-init", "bash"]).output().unwrap();
    let zsh = bin().args(["shell-init", "zsh"]).output().unwrap();
    assert!(bash.status.success());
    assert!(zsh.status.success());
    // Posix shells should emit the identical block today. This locks that
    // invariant; if we ever diverge them, this test forces a conscious change.
    assert_eq!(bash.stdout, zsh.stdout);
}

#[test]
fn shell_init_powershell_leaves_native_codex_alone() {
    bin()
        .args(["shell-init", "powershell"])
        .assert()
        .success()
        .stdout(contains("Native codex is intentionally left untouched"));
}

#[test]
fn shell_init_rejects_unknown_shell() {
    bin()
        .args(["shell-init", "fish"])
        .assert()
        .failure()
        .stderr(contains("unsupported shell"));
}
