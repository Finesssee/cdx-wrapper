# Architecture

## Overview
cdx-wrapper is a Rust CLI toolkit that manages multiple Codex accounts with per-account isolation. It provides `cdx` (fresh launch), `cdxr` (resume), and `codex-account` (account management shell helper).

## Key Components

### Account Discovery (`v2::accounts`)
Scans `~/.codex-accounts/` for directories containing `auth.json` + `metadata.toml`. Each account has a `key` (directory name), `root` (full path), `auth_file`, and `AccountMetadata` with fields like `email`, `auth_source`, `last_login_at`, `lane_key`.

### Account Selection (`v2::selector` + `cdx.rs`)
Two-phase: first `preferred_recent_login_candidate()` checks for a fresh login within a 15-minute sticky window. If found, it overrides normal selection. Otherwise, `select_account()` scores candidates by quota, activity, and health.

### Launch & Activation (`v2::launch`)
- `activate_account()`: copies account auth → shared `~/.codex/auth.json`, writes `.active_account` marker
- `resolve_launch_codex_home()`: returns `~/.codex-cdx/{account_key}` (account-scoped), creates dir structure with symlinks for shared config and isolated local files (history, sessions, sqlite)
- `run_codex()`: spawns codex process with scoped CODEX_HOME
- `persist_runtime_auth()`: after codex exits, copies runtime auth back to account snapshot, then to shared auth

### Shell Helper (`bin/codex-account`)
4000+ line bash script for account management CLI. Must be POSIX-compatible for Bash 3.2 (macOS).

## Critical Invariants
1. CODEX_HOME must always contain the account key as a path segment
2. Auth writeback must target the same account identity that was launched
3. No runtime state (sessions, sqlite, history) is shared between accounts
4. Fresh login preference expires after the sticky window
5. Old shared-layout state at `.codex-cdx/` root level is legacy and should be detected
