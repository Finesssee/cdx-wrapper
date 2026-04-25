//! Golden-style tests for the shell-init templates in `cdx_wrapper::{codex_shell_init, droid_shell_init}`.
//!
//! These lock the shapes of the generated shell blocks so later refactors
//! (e.g. moving the templates into `src/install/shell_init/`) cannot silently
//! break consumers' shell profiles.

use cdx_wrapper::{ShellKind, codex_shell_init, droid_shell_init};

#[test]
fn codex_posix_init_shape() {
    for shell in [ShellKind::Bash, ShellKind::Zsh] {
        let out = codex_shell_init(shell);
        assert!(out.contains("cdx-wrapper shell init"), "header missing");
        assert!(!out.contains("codex() {"), "must not wrap native codex");
        assert!(
            out.contains("Native `codex` is intentionally left untouched"),
            "native codex contract missing"
        );
        assert!(
            !out.contains("cdx() {") && !out.contains("cdxr() {"),
            "must not ship cdx/cdxr helper functions: {shell:?}",
        );
    }
}

#[test]
fn codex_powershell_init_shape() {
    let out = codex_shell_init(ShellKind::PowerShell);
    assert!(
        !out.contains("function codex "),
        "must not wrap native codex"
    );
    assert!(
        !out.contains("function cdx ") && !out.contains("function cdxr "),
        "must not ship cdx/cdxr helper functions",
    );
    assert!(
        out.contains("Native codex is intentionally left untouched"),
        "native codex contract missing",
    );
}

#[test]
fn droid_posix_init_shape() {
    for shell in [ShellKind::Bash, ShellKind::Zsh] {
        let out = droid_shell_init(shell);
        assert!(out.contains("droid wrapper shell init"), "header missing");
        assert!(out.contains("ddx()"), "ddx function missing");
        assert!(out.contains("droid()"), "droid function missing");
        assert!(
            out.contains("droid-account active"),
            "active account lookup missing",
        );
        assert!(
            out.contains("ddxr()") && out.contains("ddxresume()"),
            "resume helpers missing",
        );
    }
}

#[test]
fn droid_powershell_init_shape() {
    let out = droid_shell_init(ShellKind::PowerShell);
    assert!(out.contains("function ddx "), "ddx function missing");
    assert!(out.contains("function droid "), "droid function missing");
    assert!(out.contains("function ddxr "), "ddxr function missing");
    assert!(
        out.contains("Microsoft.PowerShell.Core\\droid"),
        "module-qualified droid call missing",
    );
}

#[test]
fn shell_kind_parses_common_aliases() {
    assert!(ShellKind::parse("bash").is_ok());
    assert!(ShellKind::parse("BASH").is_ok());
    assert!(ShellKind::parse("zsh").is_ok());
    assert!(ShellKind::parse("powershell").is_ok());
    assert!(ShellKind::parse("pwsh").is_ok());
    assert!(ShellKind::parse("ps1").is_ok());
    assert!(ShellKind::parse("fish").is_err());
}
