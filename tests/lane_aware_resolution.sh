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

cleanup() {
  rm -rf "$ROOT"
}
trap cleanup EXIT

write_account() {
  local account="$1"
  local label="$2"
  local email="$3"
  local identity_key="$4"
  local lane_key="$5"
  local home_dir="$ROOT/$account"
  mkdir -p "$home_dir/.codex"
  cat >"$home_dir/.codex/auth.json" <<'EOF'
{"auth_mode":"chatgpt","tokens":{"access_token":"token","refresh_token":"refresh"}}
EOF
  python3 - "$home_dir" "$label" "$email" "$identity_key" "$lane_key" <<'PY'
import json
import pathlib
import sys

home_dir = pathlib.Path(sys.argv[1])
label = sys.argv[2]
email = sys.argv[3]
identity_key = sys.argv[4]
lane_key = sys.argv[5]
(home_dir / ".codex-account.json").write_text(
    json.dumps(
        {
            "label": label,
            "email": email,
            "identity_key": identity_key,
            "lane_key": lane_key,
            "last_known_plan_tier": lane_key,
        },
        indent=2,
    )
    + "\n"
)
PY
}

write_account "demo-plus" "demo" "demo@example.com" "account:demo" "plus"
write_account "demo-team" "demo" "demo@example.com" "account:demo" "team"

plus_label="$(display_name "demo-plus")"
team_label="$(display_name "demo-team")"
if [[ "$plus_label" != "demo [plus]" ]]; then
  printf 'expected lane suffix for plus account, got %s\n' "$plus_label" >&2
  exit 1
fi
if [[ "$team_label" != "demo [team]" ]]; then
  printf 'expected lane suffix for team account, got %s\n' "$team_label" >&2
  exit 1
fi

resolved="$(resolve_account "demo [team]")"
if [[ "$resolved" != "demo-team" ]]; then
  printf 'expected lane-specific resolve, got %s\n' "$resolved" >&2
  exit 1
fi

set +e
ambiguous_output="$(resolve_account "demo" 2>&1)"
ambiguous_status=$?
set -e
if [[ $ambiguous_status -eq 0 ]]; then
  printf 'expected ambiguous resolve to fail\n' >&2
  exit 1
fi
if [[ "$ambiguous_output" != *"matches multiple lanes"* ]]; then
  printf 'expected ambiguous resolve message, got %s\n' "$ambiguous_output" >&2
  exit 1
fi

cache_file="$ROOT/snapshot.json"
cat >"$cache_file" <<'EOF'
{
  "accounts": [
    {
      "email": "demo@example.com",
      "identity_key": "account:demo",
      "lane_key": "plus",
      "record_key": "account:demo::plus",
      "quota": {"plan_type": "plus", "allowed": true, "limit_reached": false},
      "alerts": []
    },
    {
      "email": "demo@example.com",
      "identity_key": "account:demo",
      "lane_key": "team",
      "record_key": "account:demo::team",
      "quota": {"plan_type": "team", "allowed": false, "limit_reached": true},
      "alerts": []
    }
  ]
}
EOF
export CODEX_USAGE_CACHE_FILE="$cache_file"

state="$(account_cached_quota_state "demo-team")"
if [[ "$state" != "STOP" ]]; then
  printf 'expected team lane to read STOP from matching record, got %s\n' "$state" >&2
  exit 1
fi

printf 'ok\n'
