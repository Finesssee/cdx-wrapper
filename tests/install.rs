//! Integration test for `codex-account install` / `uninstall`.
//!
//! Drives the installer against a temp HOME + bin dir + profile file, then
//! asserts the expected launcher layout and profile block. This replaces the
//! inline bash/pwsh smoke steps in `.github/workflows/ci.yml` (tracked as
//! `c4-ci-install-smoke`).

use std::fs;

use assert_cmd::Command;
use tempfile::TempDir;

#[cfg(unix)]
const LAUNCHER_NAMES: &[&str] = &["cdx", "cdxr", "codex-account", "cdxquota", "cdxpanel"];

#[cfg(windows)]
const LAUNCHER_NAMES: &[&str] = &["cdx.cmd", "cdxr.cmd", "codex-account.exe"];

#[cfg(unix)]
fn shell_flag() -> &'static str {
    "bash"
}

#[cfg(windows)]
fn shell_flag() -> &'static str {
    "powershell"
}

fn profile_filename() -> &'static str {
    if cfg!(windows) {
        "Microsoft.PowerShell_profile.ps1"
    } else {
        ".bashrc"
    }
}

fn bin() -> Command {
    Command::cargo_bin("codex-account").expect("codex-account binary")
}

#[test]
fn install_creates_launchers_and_profile_block() {
    let tmp = TempDir::new().expect("tempdir");
    let bin_dir = tmp.path().join("bin");
    let profile = tmp.path().join(profile_filename());
    fs::create_dir_all(&bin_dir).unwrap();

    bin()
        .args([
            "install",
            "--shell",
            shell_flag(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--profile",
            profile.to_str().unwrap(),
        ])
        .env("HOME", tmp.path())
        .env("USERPROFILE", tmp.path())
        .assert()
        .success();

    for name in LAUNCHER_NAMES {
        let p = bin_dir.join(name);
        assert!(p.exists(), "expected launcher {} at {}", name, p.display());
    }

    let rc = fs::read_to_string(&profile).expect("profile should exist");
    assert!(
        rc.contains("cdx-wrapper"),
        "profile block missing cdx-wrapper marker:\n{rc}"
    );
}

#[test]
fn uninstall_removes_launchers_and_profile_block() {
    let tmp = TempDir::new().expect("tempdir");
    let bin_dir = tmp.path().join("bin");
    let profile = tmp.path().join(profile_filename());
    fs::create_dir_all(&bin_dir).unwrap();

    bin()
        .args([
            "install",
            "--shell",
            shell_flag(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--profile",
            profile.to_str().unwrap(),
        ])
        .env("HOME", tmp.path())
        .env("USERPROFILE", tmp.path())
        .assert()
        .success();

    bin()
        .args([
            "uninstall",
            "--shell",
            shell_flag(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--profile",
            profile.to_str().unwrap(),
        ])
        .env("HOME", tmp.path())
        .env("USERPROFILE", tmp.path())
        .assert()
        .success();

    for name in LAUNCHER_NAMES {
        let p = bin_dir.join(name);
        assert!(!p.exists(), "launcher {} should be removed", name);
    }

    if profile.exists() {
        let rc = fs::read_to_string(&profile).unwrap();
        assert!(
            !rc.contains("cdx-wrapper"),
            "profile block not removed:\n{rc}"
        );
    }
}

#[test]
fn install_with_no_profile_skips_rc_write() {
    let tmp = TempDir::new().expect("tempdir");
    let bin_dir = tmp.path().join("bin");
    let profile = tmp.path().join(profile_filename());
    fs::create_dir_all(&bin_dir).unwrap();

    bin()
        .args([
            "install",
            "--shell",
            shell_flag(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
            "--no-profile",
        ])
        .env("HOME", tmp.path())
        .env("USERPROFILE", tmp.path())
        .assert()
        .success();

    assert!(
        !profile.exists(),
        "profile {} should not be created with --no-profile",
        profile.display()
    );
}
