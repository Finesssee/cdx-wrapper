# Release checklist

Use this checklist before tagging or shipping a `cdx-wrapper` release.

## Preconditions

- Worktree is clean except for intended release changes.
- `CHANGELOG.md` has an `[Unreleased]` entry for every user-facing behavior change.
- `README.md` and topic docs match the current command surface.
- No auth files, tokens, temp transfer archives, screenshots with secrets, or `.env`
  files are staged.

## Local verification

Run the core checks:

```bash
cargo fmt --check
cargo test
cargo clippy --all-targets --all-features -- -D warnings
```

Run local smoke checks on a signed-in machine:

```bash
cdx status --json
cdx doctor
cdx doctor --deep
cdx list
cdx usage --cached
cdx health --all --cached
cdx app status --json
```

When Desktop auth is signed in, also run:

```bash
cdx app usage --json
```

Do not run `cdx app use <account>` as part of a generic release check unless
you intentionally want to switch the live Desktop account. When you do test it,
verify the warning still says to restart or quit Codex.app if the visible UI
continues to show the previous account.

## Windows verification

Follow [`docs/windows-validation.md`](windows-validation.md). At minimum:

```powershell
cargo check --bins
cargo test
.\scripts\install.ps1
cdx.cmd --help
cdxr.cmd --help
cdx.cmd app status --json
```

For the Windows Codex Desktop app path, verify a real or fake app layout with:

```powershell
cdx.cmd app status --json
```

For the Windows switcher UI, verify:

```powershell
.\apps\CDXSwitcher.Windows\install.ps1
& "$env:LOCALAPPDATA\CDXSwitcher\CDXSwitcher.cmd" -SelfTest
& "$env:LOCALAPPDATA\CDXSwitcher\CDXSwitcher.cmd"
```

Then check account rendering, `Use CLI`, `Use Desktop`, live usage refresh, sort
options, and `More -> Test Alert`.

When signed-in Windows Desktop auth is available, verify:

```powershell
cdx.cmd app usage --json
cdx.cmd app use <account> --json
```

## GitHub Actions cost guard

Normal push and pull-request CI should stay Linux-only. macOS and Windows
checks should be manual, release-only, or tag-only. Before release, inspect:

```bash
ls .github/workflows
rg -n "macos-latest|windows-latest|workflow_dispatch|pull_request|push" .github/workflows
```

## Tag and push

After checks pass:

```bash
git status --short
git tag -a vX.Y.Z -m "vX.Y.Z"
git push origin main
git push origin vX.Y.Z
```

Use one conventional commit for release prep, for example:

```bash
git commit -m "docs: add release validation checklist"
```
