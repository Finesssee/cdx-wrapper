# cdx-wrapper

Local Codex CLI account wrapper for switching ChatGPT-backed Codex identities without constant browser login churn.

This repo currently provides:

- `bin/codex-account`
- `shell/cdx.zsh`

The design goal is:

- keep only `auth.json` per account
- share the rest of the Codex state globally under `~/.codex`
- make the shell commands easy to remember with the `cdx*` family

Main commands:

```bash
cdx
cdx fin
cdxr fin
cdxp
cdxlogin
cdxstatus fin
cdxdoctor
cdxlast
cdxaccount doctor
```

Repo layout:

- `bin/codex-account`: main wrapper
- `shell/cdx.zsh`: shell aliases/functions

Current machine paths:

- shared Codex state: `/Users/fsos/.codex`
- per-account auth roots: `/Users/fsos/.codex-accounts`

If you want to use this repo as the source of truth locally, point:

- `/Users/fsos/.local/bin/codex-account` to `bin/codex-account`
- `/Users/fsos/.zshrc` to `source /Users/fsos/cdx-wrapper/shell/cdx.zsh`
