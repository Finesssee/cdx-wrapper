# CDX Switcher for Windows

Windows desktop UI for `cdx-wrapper`. It mirrors the macOS menu-bar switcher:

- lists saved accounts from `cdx list --all --json`
- shows active CLI account from `cdx active --json`
- shows active Codex Desktop account from `cdx app active --json`
- shows 5h and 7d usage from `cdx usage --all --json`
- switches CLI auth with `cdx use <account>`
- switches Windows Codex Desktop auth with `cdx app use <account> --json`
- warns when Codex Desktop may need a quit/reopen to show the new account
- sends Windows tray balloon alerts with sound for low, exhausted, and reset
  usage windows

## Install

First install the CLI wrapper:

```powershell
.\scripts\install.ps1
```

Then install the switcher:

```powershell
.\apps\CDXSwitcher.Windows\install.ps1
```

Run it from the Start Menu as **CDX Switcher**, or directly:

```powershell
& "$env:LOCALAPPDATA\CDXSwitcher\CDXSwitcher.cmd"
```

Headless validation for CI, SSM, or a server session:

```powershell
& "$env:LOCALAPPDATA\CDXSwitcher\CDXSwitcher.cmd" -SelfTest
```

## Requirements

- Windows PowerShell with WinForms support
- `cdx.cmd` or `cdx.exe` installed by `scripts\install.ps1`
- Windows Codex Desktop installed and signed in for Desktop usage/switching

If `cdx` is installed somewhere custom, set:

```powershell
$env:CDX_PATH = "C:\path\to\cdx.cmd"
```

## Behavior

`Use CLI` changes the wrapper CLI account under `%USERPROFILE%\.codex-cli`.

`Use Desktop` changes Windows Codex Desktop auth under `%USERPROFILE%\.codex`.
If the running Desktop UI still shows the old account, quit and reopen Codex
Desktop. That warning is intentional because current Desktop builds do not
guarantee a live auth reload.

Usage refreshes once when the app opens and then every five minutes. The first
open reads cached usage quickly, then refreshes live usage.
