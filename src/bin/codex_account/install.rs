use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use cdx_wrapper::ShellKind;

use super::Env;
use super::binaries::{binary_name, build_release_binaries, detect_bin_dir, detect_repo_root};
use crate::{SOURCE_BLOCK_END, SOURCE_BLOCK_START, SPECIAL_FRONTDOOR_SHIMS};

#[derive(Clone, Debug, Default)]
pub(super) struct InstallArgs {
    pub(super) shell: Option<String>,
    pub(super) bin_dir: Option<PathBuf>,
    pub(super) profile: Option<PathBuf>,
    pub(super) no_profile: bool,
}

#[derive(Clone, Debug)]
pub(super) struct InstallTarget {
    pub(super) shell: ShellKind,
    pub(super) bin_dir: PathBuf,
    pub(super) profile: Option<PathBuf>,
}

#[derive(Clone, Copy)]
pub(super) enum FrontdoorBinary {
    CdxLogin,
    CdxUsage,
}

pub(super) struct SimpleFrontdoorShim {
    pub(super) name: &'static str,
    pub(super) binary: FrontdoorBinary,
    pub(super) pre_args: &'static [&'static str],
}

pub(super) const SIMPLE_FRONTDOOR_SHIMS: &[SimpleFrontdoorShim] = &[
    SimpleFrontdoorShim {
        name: "cdxusage",
        binary: FrontdoorBinary::CdxUsage,
        pre_args: &[],
    },
    SimpleFrontdoorShim {
        name: "cdxlogin",
        binary: FrontdoorBinary::CdxLogin,
        pre_args: &[],
    },
];

pub(super) fn simple_frontdoor_shim(name: &str) -> Option<&'static SimpleFrontdoorShim> {
    SIMPLE_FRONTDOOR_SHIMS.iter().find(|shim| shim.name == name)
}

pub(super) fn frontdoor_binary_env_var(binary: FrontdoorBinary) -> &'static str {
    match binary {
        FrontdoorBinary::CdxLogin => "CDXLOGIN_BIN",
        FrontdoorBinary::CdxUsage => "CDXUSAGE_BIN",
    }
}

pub(super) fn install(env: &Env, args: &InstallArgs) -> Result<()> {
    let repo_root = detect_repo_root()?
        .ok_or_else(|| anyhow!("codex-account install must run from a repo checkout"))?;
    build_release_binaries(&repo_root)?;
    let target = resolve_install_target(env, args)?;
    let bin_dir = target.bin_dir.clone();
    fs::create_dir_all(&bin_dir)?;
    let installed_bin_dir = share_dir_for(&bin_dir).join("bin");
    fs::create_dir_all(&installed_bin_dir)?;

    let cdx_bin = repo_root
        .join("target")
        .join("release")
        .join(binary_name("cdx"));
    let cdxr_bin = repo_root
        .join("target")
        .join("release")
        .join(binary_name("cdxr"));
    let cdxlogin_bin = repo_root
        .join("target")
        .join("release")
        .join(binary_name("cdxlogin"));
    let cdxusage_bin = repo_root
        .join("target")
        .join("release")
        .join(binary_name("cdxusage"));
    let codex_account_bin = repo_root
        .join("target")
        .join("release")
        .join(binary_name("codex-account"));
    let installed_cdx_bin =
        install_binary_copy(&cdx_bin, &installed_bin_dir.join(binary_name("cdx")))?;
    let installed_cdxr_bin =
        install_binary_copy(&cdxr_bin, &installed_bin_dir.join(binary_name("cdxr")))?;
    let installed_cdxlogin_bin = install_binary_copy(
        &cdxlogin_bin,
        &installed_bin_dir.join(binary_name("cdxlogin")),
    )?;
    let installed_cdxusage_bin = install_binary_copy(
        &cdxusage_bin,
        &installed_bin_dir.join(binary_name("cdxusage")),
    )?;
    let installed_codex_account_bin = install_binary_copy(
        &codex_account_bin,
        &installed_bin_dir.join(binary_name("codex-account")),
    )?;

    for legacy_name in [
        "codex-account",
        "codex-auth",
        "codex-session",
        "cdx-panel",
        "droid-account",
    ] {
        remove_path_if_exists(&bin_dir.join(binary_name(legacy_name)))?;
    }

    install_frontdoor_shims(
        &bin_dir,
        &installed_cdx_bin,
        &installed_cdxr_bin,
        &installed_cdxlogin_bin,
        &installed_cdxusage_bin,
        &installed_codex_account_bin,
    )?;

    if let Some(rc_file) = &target.profile {
        if let Some(parent) = rc_file.parent() {
            fs::create_dir_all(parent)?;
        }
        if !rc_file.exists() {
            fs::File::create(rc_file)?;
        }

        let block = render_shell_block(target.shell, &bin_dir, &installed_codex_account_bin);
        update_rc_block(rc_file, &block)?;
    }

    println!("Installed binary: {}", installed_cdx_bin.display());
    println!("Installed binary: {}", installed_cdxr_bin.display());
    println!("Installed binary: {}", installed_cdxlogin_bin.display());
    println!("Installed binary: {}", installed_cdxusage_bin.display());
    println!(
        "Installed binary: {}",
        installed_codex_account_bin.display()
    );
    println!(
        "Installed launcher: {}",
        bin_dir.join(frontdoor_launcher_name("cdx")).display()
    );
    println!(
        "Installed launcher: {}",
        bin_dir.join(frontdoor_launcher_name("cdxr")).display()
    );
    if let Some(rc_file) = &target.profile {
        println!("Updated shell rc: {}", rc_file.display());
    } else {
        println!("Skipped shell profile update (--no-profile)");
    }
    Ok(())
}

pub(super) fn uninstall(env: &Env, args: &InstallArgs) -> Result<()> {
    let target = resolve_install_target(env, args)?;
    let bin_dir = target.bin_dir;
    for name in [
        "cdx",
        "cdxr",
        "codex-account",
        "codex-auth",
        "codex-session",
        "cdxlogin",
        "cdxusage",
        "cdx-panel",
        "droid-account",
    ] {
        remove_path_if_exists(&bin_dir.join(binary_name(name)))?;
    }
    for launcher in frontdoor_launcher_paths(&bin_dir) {
        remove_path_if_exists(&launcher)?;
    }
    let legacy_dir = share_dir_for(&bin_dir).join("legacy");
    if legacy_dir.exists() {
        remove_path_if_exists(&legacy_dir)?;
        println!("Removed legacy scripts: {}", legacy_dir.display());
    }
    if let Some(rc_file) = target.profile
        && rc_file.exists()
    {
        remove_rc_block(&rc_file)?;
        println!("Updated shell rc: {}", rc_file.display());
    }
    Ok(())
}

pub(super) fn share_dir_for(bin_dir: &Path) -> PathBuf {
    if let Ok(value) = env::var("CDX_WRAPPER_SHARE_DIR")
        && !value.trim().is_empty()
    {
        return PathBuf::from(value);
    }
    if let Some(parent) = bin_dir.parent() {
        parent.join("share").join("cdx-wrapper")
    } else {
        bin_dir.join("share").join("cdx-wrapper")
    }
}

pub(super) fn resolve_install_target(env: &Env, args: &InstallArgs) -> Result<InstallTarget> {
    let shell = match args.shell.as_deref() {
        Some(value) => ShellKind::parse(value)?,
        None => detect_shell_kind()?,
    };
    let bin_dir = args
        .bin_dir
        .clone()
        .unwrap_or_else(|| detect_bin_dir(&env.base_home));
    let profile = if args.no_profile {
        None
    } else {
        args.profile.clone()
    };
    Ok(InstallTarget {
        shell,
        bin_dir,
        profile,
    })
}

pub(super) fn install_frontdoor_shims(
    bin_dir: &Path,
    cdx_bin: &Path,
    cdxr_bin: &Path,
    cdxlogin_bin: &Path,
    cdxusage_bin: &Path,
    codex_account_bin: &Path,
) -> Result<()> {
    #[cfg(windows)]
    {
        for name in all_frontdoor_shim_names() {
            write_text_file(
                &bin_dir.join(format!("{name}.cmd")),
                &render_cmd_launcher(
                    name,
                    cdx_bin,
                    cdxr_bin,
                    cdxlogin_bin,
                    cdxusage_bin,
                    codex_account_bin,
                ),
            )?;
            write_text_file(
                &bin_dir.join(format!("{name}.ps1")),
                &render_powershell_launcher(
                    name,
                    cdx_bin,
                    cdxr_bin,
                    cdxlogin_bin,
                    cdxusage_bin,
                    codex_account_bin,
                ),
            )?;
        }
    }

    #[cfg(not(windows))]
    {
        for name in all_frontdoor_shim_names() {
            write_text_file(
                &bin_dir.join(name),
                &render_posix_launcher(
                    name,
                    cdx_bin,
                    cdxr_bin,
                    cdxlogin_bin,
                    cdxusage_bin,
                    codex_account_bin,
                ),
            )?;
        }
    }

    Ok(())
}

#[cfg(not(windows))]
pub(super) fn render_posix_launcher(
    name: &str,
    cdx_bin: &Path,
    cdxr_bin: &Path,
    cdxlogin_bin: &Path,
    cdxusage_bin: &Path,
    codex_account_bin: &Path,
) -> String {
    match name {
        "cdx" => {
            let cdx = shell_double_quote(cdx_bin);
            let codex_account = shell_double_quote(codex_account_bin);
            format!(
                "#!/usr/bin/env sh\nset -eu\nCDX_BIN=${{CDX_BIN:-{cdx}}}\nCDX_CODEX_ACCOUNT_BIN=${{CDX_CODEX_ACCOUNT_BIN:-{codex_account}}}\nexport CDX_CODEX_ACCOUNT_BIN\nexec \"$CDX_BIN\" \"$@\"\n"
            )
        }
        "cdxr" => {
            let cdxr = shell_double_quote(cdxr_bin);
            format!(
                "#!/usr/bin/env sh\nset -eu\nCDXR_BIN=${{CDXR_BIN:-{cdxr}}}\nexec \"$CDXR_BIN\" \"$@\"\n"
            )
        }
        _ => {
            let spec = simple_frontdoor_shim(name)
                .unwrap_or_else(|| panic!("unsupported launcher {name}"));
            render_simple_posix_launcher(
                spec,
                frontdoor_binary_path(spec.binary, cdxlogin_bin, cdxusage_bin),
            )
        }
    }
}

#[cfg(windows)]
fn launcher_path(path: &Path) -> String {
    let display = path.display().to_string();
    display
        .strip_prefix(r"\\?\")
        .map_or(display.clone(), ToOwned::to_owned)
}

#[cfg(windows)]
pub(super) fn render_cmd_launcher(
    name: &str,
    cdx_bin: &Path,
    cdxr_bin: &Path,
    cdxlogin_bin: &Path,
    cdxusage_bin: &Path,
    codex_account_bin: &Path,
) -> String {
    match name {
        "cdx" => {
            let cdx = launcher_path(cdx_bin);
            let codex_account = launcher_path(codex_account_bin);
            format!(
                "@echo off\r\nsetlocal\r\nif defined CDX_BIN (\r\n  set \"CDX_BIN=%CDX_BIN%\"\r\n) else (\r\n  set \"CDX_BIN={cdx}\"\r\n)\r\nif defined CDX_CODEX_ACCOUNT_BIN (\r\n  set \"CDX_CODEX_ACCOUNT_BIN=%CDX_CODEX_ACCOUNT_BIN%\"\r\n) else (\r\n  set \"CDX_CODEX_ACCOUNT_BIN={codex_account}\"\r\n)\r\n\"%CDX_BIN%\" %*\r\n"
            )
        }
        "cdxr" => {
            let cdxr = launcher_path(cdxr_bin);
            format!(
                "@echo off\r\nsetlocal\r\nif defined CDXR_BIN (\r\n  set \"CDXR_BIN=%CDXR_BIN%\"\r\n) else (\r\n  set \"CDXR_BIN={cdxr}\"\r\n)\r\n\"%CDXR_BIN%\" %*\r\n"
            )
        }
        _ => {
            let spec = simple_frontdoor_shim(name)
                .unwrap_or_else(|| panic!("unsupported launcher {name}"));
            render_simple_cmd_launcher(
                spec,
                frontdoor_binary_path(spec.binary, cdxlogin_bin, cdxusage_bin),
            )
        }
    }
}

#[cfg(windows)]
pub(super) fn render_powershell_launcher(
    name: &str,
    cdx_bin: &Path,
    cdxr_bin: &Path,
    cdxlogin_bin: &Path,
    cdxusage_bin: &Path,
    codex_account_bin: &Path,
) -> String {
    match name {
        "cdx" => {
            let cdx = powershell_quote_text(&launcher_path(cdx_bin));
            let codex_account = powershell_quote_text(&launcher_path(codex_account_bin));
            format!(
                "$ErrorActionPreference = 'Stop'\n$cdxBin = if ($env:CDX_BIN) {{ $env:CDX_BIN }} else {{ {cdx} }}\nif (-not $env:CDX_CODEX_ACCOUNT_BIN) {{ $env:CDX_CODEX_ACCOUNT_BIN = {codex_account} }}\n& $cdxBin @Args\nexit $LASTEXITCODE\n"
            )
        }
        "cdxr" => {
            let cdxr = powershell_quote_text(&launcher_path(cdxr_bin));
            format!(
                "$ErrorActionPreference = 'Stop'\n$cdxrBin = if ($env:CDXR_BIN) {{ $env:CDXR_BIN }} else {{ {cdxr} }}\n& $cdxrBin @Args\nexit $LASTEXITCODE\n"
            )
        }
        _ => {
            let spec = simple_frontdoor_shim(name)
                .unwrap_or_else(|| panic!("unsupported launcher {name}"));
            render_simple_powershell_launcher(
                spec,
                frontdoor_binary_path(spec.binary, cdxlogin_bin, cdxusage_bin),
            )
        }
    }
}

pub(super) fn all_frontdoor_shim_names() -> Vec<&'static str> {
    SPECIAL_FRONTDOOR_SHIMS
        .iter()
        .copied()
        .chain(SIMPLE_FRONTDOOR_SHIMS.iter().map(|shim| shim.name))
        .collect()
}

pub(super) fn frontdoor_binary_path<'a>(
    binary: FrontdoorBinary,
    cdxlogin_bin: &'a Path,
    cdxusage_bin: &'a Path,
) -> &'a Path {
    match binary {
        FrontdoorBinary::CdxLogin => cdxlogin_bin,
        FrontdoorBinary::CdxUsage => cdxusage_bin,
    }
}

#[cfg(not(windows))]
pub(super) fn render_simple_posix_launcher(
    spec: &SimpleFrontdoorShim,
    binary_path: &Path,
) -> String {
    let env_var = frontdoor_binary_env_var(spec.binary);
    let default_bin = shell_double_quote(binary_path);
    let prefix = render_posix_static_args(spec.pre_args);
    format!(
        "#!/usr/bin/env sh\nset -eu\n{env_var}=${{{env_var}:-{default_bin}}}\nexec \"${env_var}\"{prefix} \"$@\"\n"
    )
}

#[cfg(windows)]
pub(super) fn render_simple_cmd_launcher(spec: &SimpleFrontdoorShim, binary_path: &Path) -> String {
    let env_var = frontdoor_binary_env_var(spec.binary);
    let default_bin = launcher_path(binary_path);
    let prefix = render_cmd_static_args(spec.pre_args);
    format!(
        "@echo off\r\nsetlocal\r\nif defined {env_var} (\r\n  set \"{env_var}=%{env_var}%\"\r\n) else (\r\n  set \"{env_var}={default_bin}\"\r\n)\r\n\"%{env_var}%\"{prefix} %*\r\n"
    )
}

#[cfg(windows)]
pub(super) fn render_simple_powershell_launcher(
    spec: &SimpleFrontdoorShim,
    binary_path: &Path,
) -> String {
    let env_var = frontdoor_binary_env_var(spec.binary);
    let default_bin = powershell_quote_text(&launcher_path(binary_path));
    let binary_var = match spec.binary {
        FrontdoorBinary::CdxLogin => "$cdxloginBin",
        FrontdoorBinary::CdxUsage => "$cdxusageBin",
    };
    let prefix = render_powershell_static_args(spec.pre_args);
    format!(
        "$ErrorActionPreference = 'Stop'\n{binary_var} = if ($env:{env_var}) {{ $env:{env_var} }} else {{ {default_bin} }}\n& {binary_var}{prefix} @Args\nexit $LASTEXITCODE\n"
    )
}

#[cfg(not(windows))]
pub(super) fn render_posix_static_args(args: &[&str]) -> String {
    args.iter()
        .map(|arg| format!(" \"{arg}\""))
        .collect::<String>()
}

#[cfg(windows)]
pub(super) fn render_cmd_static_args(args: &[&str]) -> String {
    if args.is_empty() {
        String::new()
    } else {
        format!(" {}", args.join(" "))
    }
}

#[cfg(windows)]
pub(super) fn render_powershell_static_args(args: &[&str]) -> String {
    if args.is_empty() {
        String::new()
    } else {
        format!(" {}", args.join(" "))
    }
}

pub(super) fn write_text_file(path: &Path, contents: &str) -> Result<()> {
    remove_path_if_exists(path)?;
    fs::write(path, contents).with_context(|| format!("failed to write {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mut perms = fs::metadata(path)
            .with_context(|| format!("failed to stat {}", path.display()))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms)
            .with_context(|| format!("failed to chmod {}", path.display()))?;
    }
    Ok(())
}

pub(super) fn frontdoor_launcher_paths(bin_dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for name in all_frontdoor_shim_names() {
        #[cfg(windows)]
        {
            paths.push(bin_dir.join(format!("{name}.cmd")));
            paths.push(bin_dir.join(format!("{name}.ps1")));
        }
        #[cfg(not(windows))]
        {
            paths.push(bin_dir.join(name));
        }
    }
    paths
}

pub(super) fn frontdoor_launcher_name(name: &str) -> String {
    #[cfg(windows)]
    {
        match name {
            "cdx" => "cdx.cmd".to_string(),
            "cdxr" => "cdxr.cmd".to_string(),
            other => panic!("unsupported launcher {other}"),
        }
    }
    #[cfg(not(windows))]
    {
        name.to_string()
    }
}
pub(super) fn detect_shell_kind() -> Result<ShellKind> {
    if let Ok(value) = env::var("CDX_WRAPPER_SHELL") {
        return ShellKind::parse(&value);
    }
    if let Ok(shell) = env::var("SHELL")
        && let Some(name) = Path::new(&shell).file_name().and_then(|name| name.to_str())
    {
        return ShellKind::parse(name);
    }
    Ok(ShellKind::Zsh)
}

pub(super) fn render_shell_block(
    shell: ShellKind,
    bin_dir: &Path,
    codex_shell_bin: &Path,
) -> String {
    match shell {
        ShellKind::Bash | ShellKind::Zsh => {
            let bin_dir = shell_single_quote(bin_dir);
            let codex = shell_single_quote(codex_shell_bin);
            format!(
                "{SOURCE_BLOCK_START}\nexport PATH={bin_dir}:\"$PATH\"\neval \"$({codex} shell-init {})\"\n{SOURCE_BLOCK_END}\n",
                shell_name(shell),
            )
        }
        ShellKind::PowerShell => {
            let bin_dir = powershell_quote(bin_dir);
            let codex = powershell_quote(codex_shell_bin);
            format!(
                "{SOURCE_BLOCK_START}\n$env:PATH = {bin_dir} + \";\" + $env:PATH\nInvoke-Expression (& {codex} shell-init powershell | Out-String)\n{SOURCE_BLOCK_END}\n"
            )
        }
    }
}

pub(super) fn update_rc_block(path: &Path, block: &str) -> Result<()> {
    let existing = fs::read_to_string(path).unwrap_or_default();
    let updated = replace_or_append_block(&existing, block);
    fs::write(path, updated)?;
    Ok(())
}

pub(super) fn remove_rc_block(path: &Path) -> Result<()> {
    let existing = fs::read_to_string(path).unwrap_or_default();
    let updated = remove_block(&existing);
    fs::write(path, updated)?;
    Ok(())
}

pub(super) fn replace_or_append_block(existing: &str, block: &str) -> String {
    if let (Some(start), Some(end)) = (
        existing.find(SOURCE_BLOCK_START),
        existing.find(SOURCE_BLOCK_END),
    ) {
        let before = existing[..start].trim_end_matches('\n');
        let after = &existing[end + SOURCE_BLOCK_END.len()..];
        let after = after.trim_start_matches('\n');
        if before.is_empty() && after.is_empty() {
            return block.to_string();
        }
        if after.is_empty() {
            return format!("{before}\n\n{block}");
        }
        if before.is_empty() {
            return format!("{block}\n{after}");
        }
        return format!("{before}\n\n{block}\n{after}");
    }
    let trimmed = existing.trim_end_matches('\n');
    if trimmed.is_empty() {
        block.to_string()
    } else {
        format!("{trimmed}\n\n{block}")
    }
}

pub(super) fn remove_block(existing: &str) -> String {
    if let (Some(start), Some(end)) = (
        existing.find(SOURCE_BLOCK_START),
        existing.find(SOURCE_BLOCK_END),
    ) {
        let before = existing[..start].trim_end_matches('\n');
        let after = &existing[end + SOURCE_BLOCK_END.len()..];
        let after = after.trim_start_matches('\n');
        match (before.is_empty(), after.is_empty()) {
            (true, true) => String::new(),
            (false, true) => format!("{before}\n"),
            (true, false) => format!("{after}\n"),
            (false, false) => format!("{before}\n\n{after}\n"),
        }
    } else {
        existing.to_string()
    }
}

pub(super) fn install_binary_copy(src: &Path, dst: &Path) -> Result<PathBuf> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    remove_path_if_exists(dst)?;
    fs::copy(src, dst)
        .with_context(|| format!("failed to copy {} -> {}", src.display(), dst.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mut perms = fs::metadata(dst)
            .with_context(|| format!("failed to stat {}", dst.display()))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(dst, perms)
            .with_context(|| format!("failed to chmod {}", dst.display()))?;
    }
    Ok(dst.to_path_buf())
}

pub(super) fn remove_path_if_exists(path: &Path) -> Result<()> {
    if !path.exists() && path.symlink_metadata().is_err() {
        return Ok(());
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub(super) fn shell_single_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r#"'\''"#))
}

#[cfg(not(windows))]
pub(super) fn shell_double_quote(path: &Path) -> String {
    format!(
        "\"{}\"",
        path.display()
            .to_string()
            .replace('\\', r#"\\"#)
            .replace('"', r#"\""#)
            .replace('$', r#"\$"#)
            .replace('`', r#"\`"#)
    )
}

pub(super) fn powershell_quote(path: &Path) -> String {
    powershell_quote_text(&path.display().to_string())
}

pub(super) fn powershell_quote_text(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "`\""))
}

pub(super) fn shell_name(shell: ShellKind) -> &'static str {
    match shell {
        ShellKind::Bash => "bash",
        ShellKind::Zsh => "zsh",
        ShellKind::PowerShell => "powershell",
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shim_name_is_unique() {
        let mut names: Vec<&str> = SIMPLE_FRONTDOOR_SHIMS.iter().map(|s| s.name).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len(), "duplicate shim name");
    }

    #[test]
    fn simple_frontdoor_shim_lookup_roundtrips() {
        for shim in SIMPLE_FRONTDOOR_SHIMS {
            let found = simple_frontdoor_shim(shim.name).expect("lookup by name");
            assert_eq!(found.name, shim.name);
        }
        assert!(simple_frontdoor_shim("does-not-exist").is_none());
    }

    #[test]
    fn frontdoor_binary_env_var_covers_variants() {
        assert_eq!(
            frontdoor_binary_env_var(FrontdoorBinary::CdxLogin),
            "CDXLOGIN_BIN"
        );
        assert_eq!(
            frontdoor_binary_env_var(FrontdoorBinary::CdxUsage),
            "CDXUSAGE_BIN"
        );
    }
}
