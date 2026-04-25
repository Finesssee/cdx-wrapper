# Pruned legacy layer

`cdx-wrapper` has moved the normal Codex path to Rust. The old Bash/Python
script bundle under `bin/` and the old shell helper snippets under `shell/`
have been removed from the repo. They are not installed, embedded, or used as a
fallback path.

## Parity matrix

| Legacy script       | Rust successor                                 | Status            |
| ------------------- | ---------------------------------------------- | ----------------- |
| `bin/codex-account` | `src/bin/codex-account.rs`                     | Bash script removed; internal Rust helper remains for install/migration/admin. |
| `bin/codex-auth`    | none                                           | Pruned from compiled Rust surface. |
| `bin/codex-session` | none                                           | Standalone Rust binary and shared sync layer pruned. |
| `bin/cdx-panel`     | none                                           | Pruned from compiled Rust surface. |
| `bin/droid-account` | none                                           | Pruned from compiled Rust surface. |
| `bin/cdx`           | `src/bin/cdx.rs`                               | Fully ported.     |
| `bin/cdxr`          | `src/bin/cdxr.rs`                              | Fully ported.     |

## Current cleanup state

- Installer exposes only `cdx`, `cdxr`, `cdxlogin`, and `cdxusage`.
- `cdx` keeps only the supported user commands: `login`, `usage`, `list`,
  `active`, `use`, `explain`, `migrate`, `doctor`, `install`, and `uninstall`.
- Old public words like `quota`, `panel`, `rename`, `clone`, `export`, `import`,
  `sessions`, and `smart-resume` fail explicitly instead of launching Codex as
  if they were prompts.
- The internal `codex-account` binary remains only so existing install,
  uninstall, migration, and admin tests have a stable helper.

The next possible cleanup is to port the last installer/admin internals from
`src/bin/codex-account.rs` into `cdx` itself, then remove the internal helper.
