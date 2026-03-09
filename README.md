# cdx-wrapper

Local Codex CLI account wrapper for switching ChatGPT-backed Codex identities without constant browser login churn.

This repo currently provides:

- `bin/codex-account`
- `bin/cdx-panel`
- `shell/cdx.zsh`

The design goal is:

- keep only `auth.json` per account
- share the rest of the Codex state globally under `~/.codex`
- track `active` and `touched` accounts separately
- make the shell commands easy to remember with the `cdx*` family

Main commands:

```bash
cdx
cdx fin
cdxpanel
cdxr fin
cdxp
cdxlogin
cdxactive
cdxtouched
cdxstatus fin
cdxdoctor
cdxaudit
cdxfav fin on
cdxclone fin fin-backup
cdxexport fin
cdximport ./cdx-fin.tar.gz
cdxremove fin-backup
cdxlast
cdxaccount doctor
```

Repo layout:

- `bin/codex-account`: main wrapper
- `bin/cdx-panel`: keyboard-driven account control panel
- `scripts/install.sh`: install the wrapper into `~/.local/bin` and wire shell startup
- `shell/cdx.zsh`: shell aliases/functions

Current machine paths:

- shared Codex state: `~/.codex`
- per-account auth roots: `~/.codex-accounts`

Install locally:

```bash
chmod +x ~/cdx-wrapper/scripts/install.sh
~/cdx-wrapper/scripts/install.sh
source ~/.zshrc
```

Move it to a VPS:

1. Copy the repo:

```bash
rsync -av ~/cdx-wrapper user@your-vps:~/cdx-wrapper
```

2. Copy the shared Codex state and account auth store if you want the same setup there:

```bash
rsync -av ~/.codex user@your-vps:~/.codex
rsync -av ~/.codex-accounts user@your-vps:~/.codex-accounts
```

3. SSH into the VPS and install the wrapper:

```bash
ssh user@your-vps
chmod +x ~/cdx-wrapper/scripts/install.sh
~/cdx-wrapper/scripts/install.sh
source ~/.zshrc
```

4. Verify it:

```bash
cdxdoctor
cdxaudit
cdx
```

Notes:

- The wrapper itself is portable because it resolves paths relative to the repo location.
- The machine-specific pieces were the shell wiring and shim path, which `scripts/install.sh` now handles.
- If copied auth tokens are rejected on the VPS, just re-run `cdxlogin` there for the affected accounts.
- Panel state is richer now: favorites, filter, active badge, touched badge, and a help overlay on `?`.
- Session history is still shared globally in the current design, so the panel calls that out as `sessions: shared`.
