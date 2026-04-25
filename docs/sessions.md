# Sessions, resume, and naming

## Resume shapes

There are three active shapes:

- **`cdx`** — fast manual account picker, then launch.
- **`cdxr [session-id-or-thread-name]`** — account-selected native resume.
- **`codex resume ...`** — native Codex resume when called outside the wrapper.

### Account selection precedence

`cdx` and `cdxr` choose the account in this order:

1. `--account <name>`
2. `CDX_ACCOUNT`
3. `.active_account`
4. `.touched_account`
5. the only account, when exactly one exists
6. interactive picker

Session targets are passed through to native Codex after account activation.

The selected account is promoted to the global active account immediately
before the resume handoff, so fresh terminals follow it too.

## Session auth pinning

The current `cdx` / `cdxr` launch path does not route by session pin. Sessions
are shared globally under `~/.codex`, and `cdxr <target>` launches native
`codex resume <target>` with the selected account.

## Session name backfill

Native Codex owns session naming and resume listing. `cdxr` activates the
selected account, then delegates to native `codex resume ...`; it does not run
the old `codex-account sessions`, panel, or sync-name control plane.

Session history is still shared globally in the wrapper CLI home, so use
native `codex resume --all` for browsing sessions.

## Post-run queue

Wrapped Codex post-run housekeeping is queued behind a single background
worker instead of running synchronously in the foreground. That keeps
normal `codex` / `cdxr` responses fast without letting overlapping
session-sync jobs pile up and race on shared state files.

## Rollout path normalization

Wrapped `cdx` / `cdxr` launches use the wrapper CLI home as the runtime home,
so session rollouts land under the shared CLI root:
`~/.codex-cli/sessions/...`.

## Removed cleanup layer

The old stale-helper cleanup and session-name sync subsystem has been removed
from the active code. Runtime-health behavior that remains relevant should be
wired into `cdx doctor` or normal launch paths instead of carried as a legacy
command.
