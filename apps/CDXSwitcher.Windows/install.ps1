$ErrorActionPreference = 'Stop'

$sourceDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$installDir = Join-Path $env:LOCALAPPDATA 'CDXSwitcher'
$startMenuDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
$shortcutPath = Join-Path $startMenuDir 'CDX Switcher.lnk'

New-Item -ItemType Directory -Force -Path $installDir | Out-Null
New-Item -ItemType Directory -Force -Path $startMenuDir | Out-Null
Copy-Item -Force (Join-Path $sourceDir 'CDXSwitcher.ps1') $installDir
Copy-Item -Force (Join-Path $sourceDir 'CDXSwitcher.cmd') $installDir

$shell = New-Object -ComObject WScript.Shell
$shortcut = $shell.CreateShortcut($shortcutPath)
$shortcut.TargetPath = Join-Path $installDir 'CDXSwitcher.cmd'
$shortcut.WorkingDirectory = $installDir
$shortcut.WindowStyle = 7
$shortcut.Description = 'CDX Switcher for Windows'
$shortcut.Save()

Write-Host "Installed CDX Switcher to $installDir"
Write-Host "Start Menu shortcut: $shortcutPath"
Write-Host "Run: $installDir\CDXSwitcher.cmd"
