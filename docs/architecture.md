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
          ├─ codex-account  (legacy/control-plane commands)
          ├─ codex-auth     (auth-health probing)
          ├─ codex-session  (session cleanup/name sync)
          └─ cdx-panel      (interactive TUI)
```

## Binaries (`src/bin/`)

| Binary           | Role                                                                          |
| ---------------- | ----------------------------------------------------------------------------- |
| `codex-account`  | Control-plane front door. Account metadata, install/uninstall, app-server websocket bridge, compatibility shims. |
| `codex-auth`     | Real auth-health truth. Runs lightweight `codex exec` probes and classifies accounts (`healthy`, `refresh_token_reused`, `usage_limited`, `expired_or_unauthorized`, `stale_unknown`). |
| `codex-session`  | Session-name sync, rollout cleanup, post-run queue worker, wrapper-owned MCP janitor. |
| `cdx-panel`      | Keyboard-driven account control panel (ratatui).                              |
| `droid-account`  | Droid-side equivalent of `codex-account`.                                     |
| `cdx` / `cdxr`   | Active Rust launchers. Select an account, serialize auth switching, force file auth, and spawn real Codex. |

## Library (`src/`)

- `lib.rs` — shell-init template generation, `default_base_home`, auth path
  resolution, `ensure_owner_only_file`.
- `app_server.rs` — app-server probe snapshot type and on-disk cache.
- `runtime_health.rs` — stale Codex runtime detection (Linux-specific cleanup).
- `session.rs` — rollout session cleanup and post-run queue worker.
- `v2/` — the account selection subsystem:
  - `accounts.rs` — identity/lane model, dedup, canonical lane ranking.
  - `selector.rs` — quota-aware candidate scoring and selection.
  - `sessions.rs` — shared session index and target resolution.
  - `cliproxy.rs` — parsing of `cli-proxy-plus` and `~/.cli-proxy-api` exports.
  - `launch.rs` — shared-home auth activation, process locking, writeback, and env scrubbing.
  - `app_server_usage.rs`, `process_usage.rs`, `activity.rs` — live usage signals.

## Storage layout

- `~/.codex` — shared Codex state (auth currently active, sessions, index, config, skills, cache, logs).
- `~/.codex-accounts/<account>/.codex/auth.json` — per-account Codex auth snapshot.
- `~/.codex-accounts/.lock` — global launch lock held for the full child Codex process.
- `~/.codex-accounts/.recovered/` — auth files recovered after identity mismatches.
- `~/.codex/tmp/cdx-login-*` — temporary login capture homes, removed after
  successful or failed `cdxlogin` runs.
- `~/.droid-accounts/<account>/` — per-account Droid root.
- `~/.cache/codex-account-tracking/app-server/` — wrapper-owned app-server
  probe and instance ledger cache (configurable via `CODEX_APP_SERVER_CACHE_DIR`).
- `~/.codex/cache/mcp-janitor-state.json` — MCP janitor state.
- `~/.codex/log/mcp-janitor-events.jsonl` — periodic janitor event log.

## Resume flow shapes

Three distinct "resume"s exist on purpose:

1. `cdx` — fast account picker, then launch.
2. `cdx resume [target]` — pick account first, then native Codex resume.
3. `cdxr [target]` — resolve the optional target against the shared session
   index, select an account, then run native `codex resume`.

The native `codex resume ...` surface still works but is routed through the
wrapper's auth layer in wrapped shells.

## Legacy layer

The Bash/Python `bin/*` scripts are retained for fallback coverage of a small
residual set of archive-management commands. See [`legacy.md`](legacy.md) for
the current parity matrix and removal targets.
