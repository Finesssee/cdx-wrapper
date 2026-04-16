# Architecture

This document describes how `cdx-wrapper` is organized and how its pieces fit
together. It is intentionally short; specifics live next to the code.

## High-level shape

`cdx-wrapper` sits between your shell and the real `codex` / `droid` binaries.
In a wrapped shell, plain `codex` is routed through `codex-account`, which
selects the right account, mirrors its auth into place, and then execs the real
`codex`. The same pattern applies to `droid` via `droid-account`.

```
shell ──► cdx/cdxr/codex ──► codex-account ──► real codex binary
                              │
                              ├─ codex-auth      (auth-health probing)
                              ├─ codex-session   (session pins, cleanup)
                              └─ cdx-panel       (interactive TUI)
```

## Binaries (`src/bin/`)

| Binary           | Role                                                                          |
| ---------------- | ----------------------------------------------------------------------------- |
| `codex-account`  | Main front door. Account pick/launch, active/touched state, install/uninstall, app-server websocket bridge, compatibility shims. |
| `codex-auth`     | Real auth-health truth. Runs lightweight `codex exec` probes and classifies accounts (`healthy`, `refresh_token_reused`, `usage_limited`, `expired_or_unauthorized`, `stale_unknown`). |
| `codex-session`  | Session pins, session-name sync, rollout cleanup, post-run queue worker, wrapper-owned MCP janitor. |
| `cdx-panel`      | Keyboard-driven account control panel (ratatui).                              |
| `droid-account`  | Droid-side equivalent of `codex-account`.                                     |
| `cdx` / `cdxr`   | Thin launcher shims that delegate to `codex-account`.                         |

## Library (`src/`)

- `lib.rs` — shell-init template generation, `default_base_home`, auth path
  resolution, `ensure_owner_only_file`.
- `app_server.rs` — app-server probe snapshot type and on-disk cache.
- `runtime_health.rs` — stale Codex runtime detection (Linux-specific cleanup).
- `session.rs` — rollout session cleanup and post-run queue worker.
- `v2/` — the account selection subsystem:
  - `accounts.rs` — identity/lane model, dedup, canonical lane ranking.
  - `selector.rs` — quota-aware candidate scoring and selection.
  - `sessions.rs` — shared session index and per-session account pinning.
  - `cliproxy.rs` — parsing of `cli-proxy-plus` and `~/.cli-proxy-api` exports.
  - `launch.rs` — wrapper-managed process spawn and env scrubbing.
  - `app_server_usage.rs`, `process_usage.rs`, `activity.rs` — live usage signals.

## Storage layout

- `~/.codex` — shared Codex state (sessions, index, config).
- `~/.codex-accounts/<account>/` — per-account auth root.
- `~/.droid-accounts/<account>/` — per-account Droid root.
- `~/.cache/codex-account-tracking/app-server/` — wrapper-owned app-server
  probe and instance ledger cache (configurable via `CODEX_APP_SERVER_CACHE_DIR`).
- `~/.codex/cache/mcp-janitor-state.json` — MCP janitor state.
- `~/.codex/log/mcp-janitor-events.jsonl` — periodic janitor event log.

## Resume flow shapes

Three distinct "resume"s exist on purpose:

1. `cdx` — fast account picker, then launch.
2. `cdx resume [target]` — pick account first, then native Codex resume.
3. `cdxr [target]` — smart resume: pinned session account → healthy active
   account → best cached sibling lane → picker fallback.

The native `codex resume ...` surface still works but is routed through the
wrapper's auth layer in wrapped shells.

## Legacy layer

The Bash/Python `bin/*` scripts are retained for fallback coverage of a small
residual set of archive-management commands. See [`legacy.md`](legacy.md) for
the current parity matrix and removal targets.
