# Windows validation

This guide validates the native Windows CLI wrapper and the Windows Codex
Desktop bridge.

## Build and install

From a Windows PowerShell prompt in the repo:

```powershell
cargo check --bins
cargo test
.\scripts\install.ps1
```

Open a fresh PowerShell session after install, then verify the generated
launchers:

```powershell
cdx.cmd --help
cdxr.cmd --help
cdxlogin.cmd --help
cdxusage.cmd --help
```

Expected result: the commands are runnable `.cmd` launchers and do not require
the repo to be the current directory.

## CLI account wrapper

With a real native `codex.exe` on `PATH`:

```powershell
cdx.cmd login
cdx.cmd list
cdx.cmd usage --json
cdx.cmd doctor
```

Expected behavior:

- `cdx login` captures auth in a temp home and saves only `auth.json` under
  `%USERPROFILE%\.codex-accounts\<account>\.codex\auth.json`.
- `cdx` and `cdxr` use `%USERPROFILE%\.codex-cli` for wrapper CLI runtime.
- `cdx doctor` checks active account, shared CLI auth, usage cache identity,
  lock state, and token validity.
- `cdx doctor --deep` additionally checks Windows Codex Desktop readiness.

## Install Windows Codex Desktop

Official Windows Desktop install uses Microsoft Store / winget:

```powershell
winget install Codex -s msstore --accept-package-agreements --accept-source-agreements
```

On Server images where `winget` is installed but not on `PATH`, locate the App
Installer package:

```powershell
Get-AppxPackage Microsoft.DesktopAppInstaller -AllUsers |
  Select-Object PackageFullName, InstallLocation
```

Then run `winget.exe` from the reported `InstallLocation`.

The Microsoft Store layout expected by `cdx app` is:

```text
C:\Program Files\WindowsApps\OpenAI.Codex_*\app\Codex.exe
C:\Program Files\WindowsApps\OpenAI.Codex_*\app\resources\codex.exe
C:\Program Files\WindowsApps\OpenAI.Codex_*\app\resources\plugins\openai-bundled
```

Custom installs can be pointed at explicitly:

```powershell
$env:CDX_DESKTOP_APP = "C:\Path\To\Codex.exe"
$env:CDX_DESKTOP_CODEX = "C:\Path\To\resources\codex.exe"
$env:CDX_DESKTOP_PLUGIN_MARKETPLACE = "C:\Path\To\resources\plugins\openai-bundled"
```

## Windows Desktop bridge checks

Without copying or switching auth, verify discovery:

```powershell
cdx.cmd app status --json
cdx.cmd doctor --deep --json
```

Expected signals:

- `desktop_app_installed: true`
- `bundled_codex` points at the Desktop bundle's `resources\codex.exe`
- `desktop_auth_exists` becomes `true` after signing in to Codex Desktop

With signed-in Windows Desktop auth:

```powershell
cdx.cmd app usage --json
```

Expected result:

- `source` is `desktop_auth_snapshot_app_server_rpc`
- `plan` is present
- `five_hour_left` and `seven_day_left` are present
- reset times print in the Windows machine's local timezone
- no `cdx-desktop-probe-*` temp home is left under `.codex-cli\tmp`

To switch the Windows Desktop app to a saved cdx account:

```powershell
cdx.cmd app use <account> --json
```

Expected behavior:

- The selected saved account is plan-verified first.
- Free or unknown-plan accounts are refused and may be quarantined.
- Desktop `%USERPROFILE%\.codex\auth.json` is backed up as
  `auth.json.cdx-bak-*`.
- Desktop auth is replaced atomically.
- If the running Desktop UI still shows the previous account, quit and reopen
  Codex Desktop.

## Remote sandbox auth rule

Do not copy a local `auth.json` into a remote Windows sandbox unless the user
explicitly approves the exact account and target. If auth is copied for a test,
clean it before stopping the sandbox:

```powershell
Remove-Item "$env:USERPROFILE\.codex\auth.json" -ErrorAction SilentlyContinue
Remove-Item "$env:USERPROFILE\.codex\auth.json.cdx-bak-*" -ErrorAction SilentlyContinue
Remove-Item "$env:USERPROFILE\.codex-accounts\<account>" -Recurse -ErrorAction SilentlyContinue
Remove-Item "$env:USERPROFILE\.codex-cli\tmp\cdx-desktop-probe-*" -Recurse -ErrorAction SilentlyContinue
```

Also delete any temporary transfer object from S3 or other storage.

## CDX Switcher Windows app

The Windows UI lives at:

```text
apps\CDXSwitcher.Windows
```

Install it after the CLI wrapper:

```powershell
.\scripts\install.ps1
.\apps\CDXSwitcher.Windows\install.ps1
```

Run:

```powershell
& "$env:LOCALAPPDATA\CDXSwitcher\CDXSwitcher.cmd"
```

Headless validation:

```powershell
& "$env:LOCALAPPDATA\CDXSwitcher\CDXSwitcher.cmd" -SelfTest
```

Validation checklist:

- The header shows active CLI and Desktop accounts.
- Cached usage appears quickly, then live usage refreshes.
- The table shows account, email, plan, state, 5h, 5h reset, 7d, and 7d reset.
- Sort options work: Recommended, 5h Low/High, 7d Low/High, Name.
- `Use CLI` changes `%USERPROFILE%\.codex-cli\auth.json` through
  `cdx use <account>`.
- `Use Desktop` changes `%USERPROFILE%\.codex\auth.json` through
  `cdx app use <account> --json` and shows the restart warning.
- `More -> Test Alert` shows a Windows notification balloon and plays a sound.
- Low, exhausted, and recovered usage windows produce notification balloons
  when Alerts is enabled.
