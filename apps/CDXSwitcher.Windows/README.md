# CDX Switcher for Windows

Windows desktop UI for `cdx-wrapper`. It mirrors the macOS menu-bar switcher:

- lists saved accounts from `cdx list --all --json`
- shows active CLI account from `cdx active --json`
- shows active Codex Desktop account from `cdx app active --json`
- shows the same top-level layout as the macOS switcher: active CLI/Desktop
  cards, recommended next account, sort menu, alerts toggle, and account rows
- shows 5h and 7d usage from `cdx usage --all --json`
- switches CLI auth from each row with `cdx use <account>`
- switches Windows Codex Desktop auth from each row with
  `cdx app use <account> --json`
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

The installer builds a tiny GUI launcher at:

```powershell
%LOCALAPPDATA%\CDXSwitcher\CDXSwitcher.exe
```

It also creates:

- Start Menu shortcut: **CDX Switcher**
- Desktop shortcut: **CDX Switcher**

Run it from either shortcut, or directly:

```powershell
& "$env:LOCALAPPDATA\CDXSwitcher\CDXSwitcher.exe"
& "$env:LOCALAPPDATA\CDXSwitcher\CDXSwitcher.cmd"
```

Headless validation for CI, SSM, or a server session:

```powershell
& "$env:LOCALAPPDATA\CDXSwitcher\CDXSwitcher.cmd" -SelfTest
& "$env:LOCALAPPDATA\CDXSwitcher\CDXSwitcher.cmd" -SmokeUi
```

## Requirements

- Windows PowerShell with WinForms support
- `cdx.cmd` or `cdx.exe` installed by `scripts\install.ps1`
- Windows Codex Desktop installed and signed in for Desktop usage/switching

If the system C# compiler is unavailable, the installer still works and points
the shortcuts at `CDXSwitcher.cmd` instead of `CDXSwitcher.exe`.

If `cdx` is installed somewhere custom, set:

```powershell
$env:CDX_PATH = "C:\path\to\cdx.cmd"
```

## Behavior

The account list is sorted like the macOS switcher. `Recommended` puts usable
accounts with the best combined 5h/7d availability first. A row marked
`7d locked` is not switchable until the weekly reset; a row marked
`5h waiting` is not switchable until the 5h reset.
If live usage refresh discovers that a saved Plus/Pro/Team account has fallen
back to a Free plan, the row is treated as
`quarantined:subscription_inactive` immediately and both the CLI and App
buttons stay disabled.
If a row is `auth_expired`, the row action buttons become `Login` actions that
open `cdx login --account <account>` in a PowerShell window. Refresh after the
login finishes and the normal CLI/App buttons return.

The row `CLI` button changes the wrapper CLI account under
`%USERPROFILE%\.codex-cli`.

The row `App` button changes Windows Codex Desktop auth under
`%USERPROFILE%\.codex`.
If the running Desktop UI still shows the old account, quit and reopen Codex
Desktop. That warning is intentional because current Desktop builds do not
guarantee a live auth reload.

Usage refreshes once when the app opens and then every five minutes. The first
open reads cached usage quickly, then refreshes live usage through isolated
temporary auth homes so Login/Reauth and account switching are not blocked by
the refresh.
