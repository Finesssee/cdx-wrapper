# Architecture

This document describes how `cdx-wrapper` is organized and how its pieces fit
together. It is intentionally short; specifics live next to the code.

## High-level shape

`cdx-wrapper` sits between your shell and the real `codex` binary.
In a wrapped shell, `cdx` / `cdxr` select the right account, mirror only its
`auth.json` into shared wrapper CLI home `~/.codex-cli/auth.json`, and then
spawn the real `codex` with `CODEX_HOME=~/.codex-cli` and file-backed auth
forced. Desktop Codex.app keeps using the separate `~/.codex` home.

```
shell ──► cdx/cdxr ──► shared ~/.codex-cli auth swap ──► real codex binary
          │
          ├─ cdxlogin       (temporary-home login capture)
          ├─ cdxusage       (active-account structured usage probe)
          └─ codex-account  (internal install/migration/admin helper)
```

## Binaries (`src/bin/`)

| Binary           | Role                                                                          |
| ---------------- | ----------------------------------------------------------------------------- |
| `cdx` / `cdxr`   | Active Rust launchers. Select an account, serialize auth switching, force file auth, and spawn real Codex. |
| `cdxlogin`       | Temporary `CODEX_HOME` login capture. Stores only `auth.json` per account. |
| `cdxusage`       | Active-account app-server rate-limit snapshot with per-account cache. |
| `codex-account`  | Internal helper for install/uninstall, migration, shell-init, and admin compatibility while those internals are still being ported. |

## Library (`src/`)

- `lib.rs` — shell-init template generation, `default_base_home`, auth path
  resolution, `ensure_owner_only_file`.
- `v2/` — the account selection subsystem:
  - `accounts.rs` — identity/lane model, dedup, canonical lane ranking.
  - `launch.rs` — shared CLI-home auth activation, process locking, writeback, and env scrubbing.
  - `login.rs` — temporary-home file-auth login capture.
  - `migration.rs` — auth-only import from legacy `~/.codex-cdx`.
  - `usage.rs` — active-account app-server usage capture, `/status` fallback, and cache.

## Storage layout

- `~/.codex` — desktop Codex app state; `cdx-wrapper` does not activate accounts here.
- `~/.codex-cli` — wrapper CLI Codex home (active auth, sessions, index, cache, logs).
- `~/.codex-accounts/<account>/.codex/auth.json` — per-account Codex auth snapshot.
- `~/.codex-accounts/.lock` — global launch lock held for the full child Codex process.
- `~/.codex-accounts/.recovered/` — auth files recovered after identity mismatches.
- `~/.codex-cli/tmp/cdx-login-*` — temporary login capture homes, removed after
  successful or failed `cdxlogin` runs.

## Resume flow shapes

Two wrapper resume shapes exist on purpose:

1. `cdx` — fast account picker, then launch.
2. `cdxr [target]` — select an account, then run native `codex resume`.

Native `codex resume ...` is left untouched by shell init. Use `cdxr` when the
resume needs account activation. `cdxr` resolves human targets from the shared
session index and then delegates to native Codex.

## Legacy Layer

The Bash/Python `bin/*` scripts and old shell snippets have been removed. The
Rust code no longer embeds or executes them as a fallback. Hidden legacy helper
commands now fail with guidance to use the supported `cdx` surface.
