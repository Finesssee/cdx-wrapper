# Legacy Bash/Python layer

`cdx-wrapper` has moved the normal Codex path to Rust. The scripts under
`bin/` are retained as source archive and migration reference material; they are
not part of the normal installed `cdx` surface.

## Parity matrix

| Legacy script       | Rust successor                                 | Status            |
| ------------------- | ---------------------------------------------- | ----------------- |
| `bin/codex-account` | `src/bin/codex-account.rs`                     | Internal Rust helper remains; Bash script is archive material. |
| `bin/codex-auth`    | none                                           | Pruned from compiled Rust surface. |
| `bin/codex-session` | `src/session.rs` for shared index sync only    | Standalone Rust binary pruned. |
| `bin/cdx-panel`     | none                                           | Pruned from compiled Rust surface. |
| `bin/droid-account` | none                                           | Pruned from compiled Rust surface. |
| `bin/cdx`           | `src/bin/cdx.rs`                               | Fully ported.     |
| `bin/cdxr`          | `src/bin/cdxr.rs`                              | Fully ported.     |

## Removal plan

The legacy scripts will be removed in stages:

1. **Now:** Installer exposes only `cdx`, `cdxr`, `cdxlogin`, and `cdxusage`.
   The `codex-account` binary is built only as an internal helper for `cdx`.
2. **Next:** Port the remaining `codex-account` install/account-management
   internals directly into `cdx` subcommands.
3. **Cleanup:** Delete the archived Bash/Python scripts once the internal
   `codex-account` helper is no longer needed.

No release numbers are committed here — this is an ordering, not a schedule.

## Why keep the fallback at all?

Only as reference material. The supported user workflow is `cdx`, and the
compiled Rust surface no longer includes the old diagnostic/panel/Droid
binaries.
