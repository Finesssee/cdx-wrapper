#!/usr/bin/env bash

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# Load function definitions without triggering the CLI dispatch at the end.
# shellcheck source=/dev/null
source <(awk '/^cmd="\$\{1:-\}"/ { exit } { print }' "$REPO_ROOT/bin/codex-account")

ROOT_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$ROOT_DIR"
}
trap cleanup EXIT

BASE_HOME="$ROOT_DIR/base-home"
ROOT="$ROOT_DIR/accounts"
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

mkdir -p "$BASE_HOME/cli-proxy-plus/logs" "$ROOT"

cat >"$BASE_HOME/cli-proxy-plus/sync-cdx-codex-auths" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'sync %s\n' "$*" >> "$CDX_TEST_TRACKER_LOG"
EOF
chmod +x "$BASE_HOME/cli-proxy-plus/sync-cdx-codex-auths"

cat >"$BASE_HOME/cli-proxy-plus/codex-usage.py" <<'EOF'
#!/usr/bin/env python3
import os
from pathlib import Path
Path(os.environ["CDX_TEST_TRACKER_LOG"]).write_text(
    Path(os.environ["CDX_TEST_TRACKER_LOG"]).read_text() + "codex-usage\n"
)
EOF
chmod +x "$BASE_HOME/cli-proxy-plus/codex-usage.py"

cat >"$BASE_HOME/cli-proxy-plus/ai-usage.py" <<'EOF'
#!/usr/bin/env python3
import os
from pathlib import Path
Path(os.environ["CDX_TEST_TRACKER_LOG"]).write_text(
    Path(os.environ["CDX_TEST_TRACKER_LOG"]).read_text() + "ai-usage\n"
)
EOF
chmod +x "$BASE_HOME/cli-proxy-plus/ai-usage.py"

TRACKER_LOG="$ROOT_DIR/tracker.log"
: > "$TRACKER_LOG"
export CDX_TEST_TRACKER_LOG="$TRACKER_LOG"

refresh_external_usage_tracking "swp2063"

grep -q "sync --account swp2063" "$TRACKER_LOG" || {
  printf 'expected sync invocation, got:\n%s\n' "$(cat "$TRACKER_LOG")" >&2
  exit 1
}

grep -q "codex-usage" "$TRACKER_LOG" || {
  printf 'expected codex-usage refresh, got:\n%s\n' "$(cat "$TRACKER_LOG")" >&2
  exit 1
}

grep -q "ai-usage" "$TRACKER_LOG" || {
  printf 'expected ai-usage refresh, got:\n%s\n' "$(cat "$TRACKER_LOG")" >&2
  exit 1
}

printf 'ok\n'
