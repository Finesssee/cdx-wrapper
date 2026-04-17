# Sessions, resume, and naming

## Resume shapes

There are three shapes:

- **`cdx`** — fast manual account picker, then launch.
- **`cdx resume [session-id-or-thread-name]`** — pick account first, then
  native Codex resume.
- **`cdxr [session-id-or-thread-name]`** — smart resume.
- **`codex resume ...`** — native command surface, still routed through the
  wrapper's auth layer in normal shells.

### Smart-resume precedence

`cdxr` takes the fastest safe path:

1. pinned session account, if the target is a known session pin
2. healthy active account (only when it has a verified `OK/WARN` cached
   state)
3. best cached sibling lane for the same identity when one exists as a real
   saved root
4. best verified cached `OK/WARN` account globally
5. picker, only when quota truth is too weak or too weakly matched

Named session targets (e.g. `cdxr weekly-review`) resolve against the
shared session index first, so the wrapper jumps straight to the real
session id instead of making Codex do a slower fuzzy search after account
selection.

When `cdxr` falls back to the picker and you choose a different account,
that selection is promoted to the global active account immediately before
the resume handoff, so fresh terminals follow it too.

## Session auth pinning

Sessions can be pinned to a specific account independently from the active
account. `cdxr <session>` checks that pin first. After a resume or normal
wrapped Codex run exits, the latest touched session is auto-pinned back to
the account that ran it, so future resumes keep following the same auth
choice.

`cdxsessions` shows the shared session list with thread names next to exact
ids plus the pinned-account label. Inside `cdxpanel`, `R` prompts for a
session id and resumes the selected account into it.

## Session name backfill

Wrapper-launched Codex sessions get backfilled automatically after Codex
exits. `codex-account sessions` and resume target resolution also backfill
missing names from your real Codex history.

Stable human-readable names are written into
`~/.codex/session_index.jsonl`, so native `codex resume --all` benefits
too. `codex-account sessions` layers dynamic badges like `active`, `stale`,
`old`, and `greeting-only` on top for display; the saved thread name stays
clean.

Labels use a cleaner custom scheme instead of raw `hi`/`hello` garbage.
`codex-account sync-session-names --refresh-bad` is intentionally
conservative: it rewrites only explicit junk or fallback labels such as
`hi`, `ok`, `greeting-only · session ...`, `session ...`,
`<turn_aborted> ...`, or loader-noise placeholders, and leaves rough or
manual human labels alone.

Session history is still shared globally in the current design, so the
panel calls that out as `sessions: shared`.

## Post-run queue

Wrapped Codex post-run housekeeping is queued behind a single background
worker instead of running synchronously in the foreground. That keeps
normal `codex` / `cdxr` responses fast without letting overlapping
session-sync jobs pile up and race on shared state files.

## Rollout path normalization

Wrapped Codex launches normalize shared rollout paths back to the global
`~/.codex/sessions/...` root before and after launch. That keeps the shared
state DB from accumulating account-local symlink paths and cuts down on
slow native resume read-repair churn.

## Stale helper cleanup

Wrapped Codex launches also scan for stale shared `arg0` helper runtimes
before spawning a fresh `codex` process. This catches the recurring
`Failed to apply patch` / `os error 2` failure mode where an older still-
running session kept `PATH` entries pointing at deleted helper targets from
an old Codex install under `/usr/lib/node_modules/@openai/codex/...`.

`codex-account cleanup` also kills stale Codex runtime trees whose `PATH`
still references broken shared `~/.codex/tmp/arg0/codex-arg0*` helper dirs
or the deleted legacy `/usr/lib/node_modules/@openai/codex` install path,
then prunes broken helper dirs that are no longer referenced by any live
process.

See [`docs/runtime.md`](runtime.md) for the full runtime-health model and
MCP janitor.
