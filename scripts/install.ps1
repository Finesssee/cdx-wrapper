$ErrorActionPreference = 'Stop'

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$repoDir = Split-Path -Parent $scriptDir
$manifestPath = Join-Path $repoDir 'Cargo.toml'
$codexAccountBin = Join-Path $repoDir 'target\release\codex-account.exe'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'install.ps1 needs cargo available so it can build codex-account first.'
}

& cargo build `
    --manifest-path $manifestPath `
    --release `
    --bin cdx `
    --bin cdxr `
    --bin cdxlogin `
    --bin codex-account `
    --bin codex-auth `
    --bin codex-session `
    --bin cdx-panel `
    --bin droid-account

if (-not (Test-Path $codexAccountBin)) {
    throw "missing built codex-account binary at $codexAccountBin"
}

& $codexAccountBin install @args
