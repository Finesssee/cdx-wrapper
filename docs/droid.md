# Droid wrapper

Droid has a parallel wrapper, but its storage model is separate from Codex
on purpose.

## Storage

- Account roots live under `~/.droid-accounts/<account>`.
- Auth is isolated per account in `<account>/.factory/auth.encrypted`.
- Sessions and history are shared by default with the real `~/.factory`.
- Per-account isolation is available via:

  ```bash
  droid-account sharing <account> isolated
  ```

## Launch shapes

- `ddx` — launch Droid under the active Droid account (or bypass with
  `command droid`).
- `ddx resume` — picker-first resume.
- `ddxr` — smart pinned / active-account path.
- `ddxsessions` — reads the shared Droid sessions and shows pinned account
  labels.

Plain `droid` in a wrapped shell routes through the active Droid account
unless you bypass with `command droid`.

## Active-account overrides

- `ddxuse <account>` — Droid analogue of `cdxuse`. The matching
  machine-wide active-account override.
- `ddxactive` — print active Droid account.

## Usage

- `DROID_USAGE_TOOL` — powers `ddxusage`
- `DROID_USAGE_CACHE_FILE` — Droid audit / picker quota snapshots
- `DROID_USAGE_LIVE_TOOL` — powers `ddxlive`; falls back to
  `AI_USAGE_LIVE_TOOL` if unset.

## Surface parity

The full Droid command surface lives in the Rust `droid-account` binary:
account exec, resume flows, sessions, login, shell, sharing, clone,
remove, and logout. The legacy `bin/droid-account` Bash is preserved as a
fallback but no longer the primary implementation.
