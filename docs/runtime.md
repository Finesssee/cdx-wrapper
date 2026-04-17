# Runtime health: app-server, websocket bridge, MCP janitor

## Architecture split

- **`codex-account`** — account launch, active/touched state, login/logout,
  compatibility shims
- **`codex-auth`** — real auth-health truth
- **`codex-session`** — session pins, session-name sync, rollout cleanup,
  post-run maintenance

## App-server

`codex app-server` is wrapped. When an active Codex account is selected,
plain `codex app-server ...` launches under that account instead of
bypassing the wrapper.

Wrapper-owned app-server caches live under `$CODEX_APP_SERVER_CACHE_DIR`
when set, or `~/.cache/codex-account-tracking/app-server` by default.
Probe snapshots seed lane and rate-limit truth, and instance ledgers
capture recent app-server activity for `aiu` and VMC.

Native `cdx` / `cdxr` selection is app-server-first. See
[`docs/quota.md`](quota.md#app-server-first-selection) for the ranking
rules.

### Websocket bridge

Wrapped app-server websocket listeners are bridged through the selected
account.

- `ws://127.0.0.1:PORT` works out of the box.
- `--ws-auth capability-token --ws-token-file ...` is supported for guarded
  listeners.
- `--ws-auth signed-bearer-token` is **rejected** instead of pretending to
  support it.

The websocket bridge keeps the upstream Codex child on `stdio://`
internally, hides wrapper-owned sideband account / rate-limit /
thread-list requests from clients, and seeds per-connection ledgers after
`initialize` so `aiu` and VMC can track app-server usage without waiting
for the client to ask for account state itself.

## MCP lifecycle

Wrapper-owned MCP cleanup is part of session maintenance.

- `codex-session mcp-status` and `codex-account mcp-status` show
  candidate / stale account-local `morph-mcp` groups that no longer have a
  live Codex ancestor.
- `codex-account cleanup` reaps them.
- Wrapped launches run the same cleanup pass automatically before starting
  a new Codex process.

### Classification

`codex-session mcp-report --json --all-states` classifies managed local
MCP groups as:

- `active`
- `candidate_stale`
- `stale`
- `global_manual`
- `unsafe_group`

It also tracks unmanaged local command-backed MCP servers from your Codex
config, and writes janitor state under
`~/.codex/cache/mcp-janitor-state.json`.

Global/manual `npx @morphllm/morphmcp` runs are ignored by default so the
janitor only touches wrapper-owned account homes unless you explicitly opt
into `--include-global`.

## MCP janitor (macOS)

`scripts/install.sh` installs
`~/Library/LaunchAgents/cdx-wrapper.mcp-janitor.plist`. It runs every 15
minutes:

```text
codex-session cleanup-stale-mcp \
  --quiet --trigger-source periodic --require-consecutive-stale
```

Event logs go to `~/.codex/log/mcp-janitor-events.jsonl`.
`codex-session janitor-status --json` or `cdxdoctor` report whether that
agent is actually loaded.

Set `CDX_WRAPPER_DISABLE_MCP_JANITOR=1` to skip installation. Set
`CDX_WRAPPER_LAUNCH_AGENT_PATH` to override the plist path.

## Doctor and audit runtime surfaces

- **`cdxdoctor`** reports runtime-helper health: stale root pids, affected
  accounts, and broken shared `arg0` helper dirs, so you can spot stale
  pre-upgrade sessions before they trip `apply_patch`.
- **`cdxaudit`** includes `mcp_stale`, `mcp_candidate`, `mcp_rss_mb`, and
  `runtime_health` columns so you can see which accounts are carrying
  local MCP memory and whether any account still has stale shared helper
  sessions attached.
