# Architecture

This document describes how `cdx-wrapper` is organized and how its pieces fit
together. It is intentionally short; specifics live next to the code.

## High-level shape

`cdx-wrapper` sits between your shell and the real `codex` / `droid` binaries.
In a wrapped shell, `cdx` / `cdxr` select the right account, mirror only its
`auth.json` into shared `~/.codex/auth.json`, and then spawn the real `codex`
with file-backed auth forced. The same broad wrapper pattern applies to `droid`
via `droid-account`.

```
shell ──► cdx/cdxr ──► shared ~/.codex auth swap ──► real codex binary
          │
          ├─ cdxlogin       (temporary-home login capture)
          ├─ cdxusage       (active-account structured usage probe)
          └─ codex-account  (install, metadata, migration, compatibility)
```

## Binaries (`src/bin/`)

| Binary           | Role                                                                          |
| ---------------- | ----------------------------------------------------------------------------- |
| `cdx` / `cdxr`   | Active Rust launchers. Select an account, serialize auth switching, force file auth, and spawn real Codex. |
| `cdxlogin`       | Temporary `CODEX_HOME` login capture. Stores only `auth.json` per account. |
| `cdxusage`       | Active-account app-server rate-limit snapshot with per-account cache. |
| `codex-account`  | Control-plane front door for install/uninstall, account metadata, migration, and compatibility commands. |
| `codex-auth`     | Auth-health probing for legacy/control-plane diagnostics. |
| `codex-session`  | Session-name sync, rollout cleanup, post-run queue worker, wrapper-owned MCP janitor. |
| `cdx-panel`      | Legacy keyboard-driven account panel.                              |
| `droid-account`  | Droid-side equivalent of `codex-account`.                                     |

## Library (`src/`)

- `lib.rs` — shell-init template generation, `default_base_home`, auth path
  resolution, `ensure_owner_only_file`.
- `runtime_health.rs` — stale Codex runtime detection (Linux-specific cleanup).
- `session.rs` — rollout session cleanup and post-run queue worker.
- `v2/` — the account selection subsystem:
  - `accounts.rs` — identity/lane model, dedup, canonical lane ranking.
  - `launch.rs` — shared-home auth activation, process locking, writeback, and env scrubbing.
  - `login.rs` — temporary-home file-auth login capture.
  - `migration.rs` — auth-only import from legacy `~/.codex-cdx`.
  - `usage.rs` — active-account app-server usage capture, `/status` fallback, and cache.

## Storage layout

- `~/.codex` — shared Codex state (auth currently active, sessions, index, config, skills, cache, logs).
- `~/.codex-accounts/<account>/.codex/auth.json` — per-account Codex auth snapshot.
- `~/.codex-accounts/.lock` — global launch lock held for the full child Codex process.
- `~/.codex-accounts/.recovered/` — auth files recovered after identity mismatches.
- `~/.codex/tmp/cdx-login-*` — temporary login capture homes, removed after
  successful or failed `cdxlogin` runs.
- `~/.droid-accounts/<account>/` — per-account Droid root.
- `~/.codex/cache/mcp-janitor-state.json` — MCP janitor state.
- `~/.codex/log/mcp-janitor-events.jsonl` — periodic janitor event log.

## Resume flow shapes

Two wrapper resume shapes exist on purpose:

1. `cdx` — fast account picker, then launch.
2. `cdxr [target]` — select an account, then run native `codex resume`.

Native `codex resume ...` is left untouched by shell init. Use `cdxr` when the
resume needs account activation.

## Legacy layer

The Bash/Python `bin/*` scripts are retained for fallback coverage of a small
residual set of archive-management commands. See [`legacy.md`](legacy.md) for
the current parity matrix and removal targets.
