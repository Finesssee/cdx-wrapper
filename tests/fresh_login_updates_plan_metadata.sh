#!/usr/bin/env bash

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# Load function definitions without triggering the CLI dispatch at the end.
# shellcheck source=/dev/null
source <(awk '/^cmd="\$\{1:-\}"/ { exit } { print }' "$REPO_ROOT/bin/codex-account")

ROOT="$(mktemp -d)"
BASE_HOME="$ROOT/base-home"
GLOBAL_CODEX_DIR="$BASE_HOME/.codex"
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
ACTIVE_ACCOUNT_FILE="$ROOT/.active_account"
TOUCHED_ACCOUNT_FILE="$ROOT/.touched_account"
SESSION_PINS_FILE="$ROOT/.session-account-pins.json"
LAST_ACCOUNT_FILE="$ACTIVE_ACCOUNT_FILE"
LEGACY_LAST_ACCOUNT_FILE="$ROOT/.last_account"
POST_RUN_DIR="$ROOT/.post-run"
POST_RUN_QUEUE_DIR="$POST_RUN_DIR/queue"
POST_RUN_LOCK_DIR="$POST_RUN_DIR/worker.lock"

cleanup() {
  rm -rf "$ROOT"
}
trap cleanup EXIT

account="test-plan-account"
home_dir="$ROOT/$account"
mkdir -p "$home_dir/.codex"

python3 - "$home_dir/.codex/auth.json" <<'PY'
import base64
import json
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
payload = {
    "email": "team-user@example.com",
    "name": "Team User",
    "https://api.openai.com/auth": {
        "chatgpt_plan_type": "team",
    },
}
payload_bytes = json.dumps(payload, separators=(",", ":")).encode()
payload_b64 = base64.urlsafe_b64encode(payload_bytes).decode().rstrip("=")
id_token = f"eyJhbGciOiJub25lIn0.{payload_b64}.signature"
path.write_text(
    json.dumps(
        {
            "auth_mode": "chatgpt",
            "tokens": {
                "id_token": id_token,
                "access_token": "new-access-token",
                "refresh_token": "new-refresh-token",
                "account_id": "acct_team_user",
            },
        }
    )
)
PY

cat >"$home_dir/.codex-account.json" <<'EOF'
{
  "label": "team-user",
  "email": "team-user@example.com",
  "name": "Old Name",
  "plan": "plus",
  "last_known_plan_type": "plus"
}
EOF

write_metadata "$home_dir" "$account"
update_auth_metadata "$home_dir" "fresh_login"

python3 - "$home_dir/.codex-account.json" <<'PY'
import json
import pathlib
import sys

data = json.loads(pathlib.Path(sys.argv[1]).read_text())
assert data["plan"] == "team", data
assert data["last_known_plan_type"] == "team", data
assert data["email"] == "team-user@example.com", data
assert data["name"] == "Team User", data
assert data.get("last_plan_seen_at"), data
PY

printf 'ok\n'
