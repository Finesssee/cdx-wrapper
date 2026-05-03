$ErrorActionPreference = 'Stop'

$sourceDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$installDir = Join-Path $env:LOCALAPPDATA 'CDXSwitcher'
$startMenuDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
$shortcutPath = Join-Path $startMenuDir 'CDX Switcher.lnk'
$desktopDir = [Environment]::GetFolderPath('Desktop')
$desktopShortcutPath = if ($desktopDir) { Join-Path $desktopDir 'CDX Switcher.lnk' } else { $null }

New-Item -ItemType Directory -Force -Path $installDir | Out-Null
New-Item -ItemType Directory -Force -Path $startMenuDir | Out-Null
Copy-Item -Force (Join-Path $sourceDir 'CDXSwitcher.ps1') $installDir
Copy-Item -Force (Join-Path $sourceDir 'CDXSwitcher.cmd') $installDir
Copy-Item -Force (Join-Path $sourceDir 'CDXSwitcherLauncher.cs') $installDir

$launcherExe = Join-Path $installDir 'CDXSwitcher.exe'
$launcherSource = Join-Path $installDir 'CDXSwitcherLauncher.cs'
$csc = Join-Path ([System.Runtime.InteropServices.RuntimeEnvironment]::GetRuntimeDirectory()) 'csc.exe'
$shortcutTarget = Join-Path $installDir 'CDXSwitcher.cmd'
if (Test-Path $csc) {
    try {
        & $csc /nologo /target:winexe /reference:System.Windows.Forms.dll /out:$launcherExe $launcherSource
        if ($LASTEXITCODE -eq 0 -and (Test-Path $launcherExe)) {
            $shortcutTarget = $launcherExe
        } else {
            Write-Warning 'Could not build CDXSwitcher.exe; shortcuts will use CDXSwitcher.cmd.'
        }
    } catch {
        Write-Warning "Could not build CDXSwitcher.exe; shortcuts will use CDXSwitcher.cmd. $($_.Exception.Message)"
    }
} else {
    Write-Warning 'csc.exe was not found; shortcuts will use CDXSwitcher.cmd.'
}

$shell = New-Object -ComObject WScript.Shell
foreach ($path in @($shortcutPath, $desktopShortcutPath)) {
    if (-not $path) {
        continue
    }
    $shortcut = $shell.CreateShortcut($path)
    $shortcut.TargetPath = $shortcutTarget
    $shortcut.WorkingDirectory = $installDir
    $shortcut.WindowStyle = 7
    $shortcut.Description = 'CDX Switcher for Windows'
    if (Test-Path $launcherExe) {
        $shortcut.IconLocation = "$launcherExe,0"
    }
    $shortcut.Save()
}

Write-Host "Installed CDX Switcher to $installDir"
Write-Host "Launcher: $shortcutTarget"
Write-Host "Start Menu shortcut: $shortcutPath"
if ($desktopShortcutPath) {
    Write-Host "Desktop shortcut: $desktopShortcutPath"
} else {
    Write-Host 'Desktop shortcut skipped: no Desktop folder was available in this session'
}
Write-Host "Run: $installDir\CDXSwitcher.cmd"
