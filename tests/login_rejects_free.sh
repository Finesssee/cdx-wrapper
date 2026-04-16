#!/usr/bin/env bash

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# shellcheck source=/dev/null
source <(awk '/^case "\$cmd" in$/{exit} {print}' "$REPO_ROOT/bin/codex-account")

ROOT="$(mktemp -d)"
ACTIVE_ACCOUNT_FILE="$ROOT/.active_account"
TOUCHED_ACCOUNT_FILE="$ROOT/.touched_account"
SESSION_PINS_FILE="$ROOT/.session-account-pins.json"
LAST_ACCOUNT_FILE="$ACTIVE_ACCOUNT_FILE"
LEGACY_LAST_ACCOUNT_FILE="$ROOT/.last_account"
POST_RUN_DIR="$ROOT/.post-run"
POST_RUN_QUEUE_DIR="$POST_RUN_DIR/queue"
POST_RUN_LOCK_DIR="$POST_RUN_DIR/worker.lock"
GLOBAL_CODEX_DIR="$ROOT/.codex"
GLOBAL_CONFIG_FILE="$GLOBAL_CODEX_DIR/config.toml"
GLOBAL_AGENTS_FILE="$GLOBAL_CODEX_DIR/AGENTS.md"
GLOBAL_MODELS_CACHE_FILE="$GLOBAL_CODEX_DIR/models_cache.json"
GLOBAL_VERSION_FILE="$GLOBAL_CODEX_DIR/version.json"
GLOBAL_PERSONALITY_MIGRATION_FILE="$GLOBAL_CODEX_DIR/.personality_migration"
GLOBAL_HISTORY_FILE="$GLOBAL_CODEX_DIR/history.jsonl"
GLOBAL_SESSION_INDEX_FILE="$GLOBAL_CODEX_DIR/session_index.jsonl"
GLOBAL_STATE_SQLITE_FILE="$GLOBAL_CODEX_DIR/state_5.sqlite"
GLOBAL_SKILLS_DIR="$GLOBAL_CODEX_DIR/skills"
GLOBAL_MEMORIES_DIR="$GLOBAL_CODEX_DIR/memories"
GLOBAL_RULES_DIR="$GLOBAL_CODEX_DIR/rules"
GLOBAL_VENDOR_IMPORTS_DIR="$GLOBAL_CODEX_DIR/vendor_imports"
GLOBAL_CACHE_DIR="$GLOBAL_CODEX_DIR/cache"
GLOBAL_LOG_DIR="$GLOBAL_CODEX_DIR/log"
GLOBAL_SESSIONS_DIR="$GLOBAL_CODEX_DIR/sessions"
GLOBAL_SHELL_SNAPSHOTS_DIR="$GLOBAL_CODEX_DIR/shell_snapshots"
GLOBAL_SQLITE_DIR="$GLOBAL_CODEX_DIR/sqlite"
GLOBAL_TMP_DIR="$GLOBAL_CODEX_DIR/tmp"

cleanup() {
  rm -rf "$ROOT"
}
trap cleanup EXIT

perform_login() {
  local home_dir="$1"
  mkdir -p "$home_dir/.codex"
  python3 - "$home_dir/.codex/auth.json" <<'PY'
import base64
import json
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
claims = {
    "email": "freebie@example.com",
    "name": "Freebie",
    "https://api.openai.com/auth": {
        "chatgpt_plan_type": "free",
        "chatgpt_user_id": "user-free",
        "organizations": [
            {
                "id": "org-free",
                "title": "Personal",
                "is_default": True,
            }
        ],
    },
}
payload = base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=")
token = f"header.{payload}.sig"
path.write_text(
    json.dumps(
        {
            "tokens": {
                "id_token": token,
                "access_token": "access",
                "refresh_token": "refresh",
            }
        },
        indent=2,
    )
    + "\n"
)
PY
}

set +e
output="$(auto_login 2>&1)"
status=$?
set -e

if [[ $status -eq 0 ]]; then
  printf 'expected free login to be rejected\n' >&2
  exit 1
fi

if [[ "$output" != *"refusing to add free accounts to the native cdx pool"* ]]; then
  printf 'expected rejection message, got %s\n' "$output" >&2
  exit 1
fi

if find "$ROOT" -maxdepth 1 -mindepth 1 -type d -name 'freebie*' | grep -q .; then
  printf 'expected no free account directories to be created\n' >&2
  exit 1
fi

if [[ -s "$ACTIVE_ACCOUNT_FILE" || -s "$TOUCHED_ACCOUNT_FILE" ]]; then
  printf 'expected active/touched markers to stay empty after free login rejection\n' >&2
  exit 1
fi

printf 'ok\n'
