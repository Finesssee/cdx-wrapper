#!/usr/bin/env bash

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# Load function definitions without triggering the CLI dispatch at the end.
# shellcheck source=/dev/null
source <(awk '/^cmd="\$\{1:-\}"/ { exit } { print }' "$REPO_ROOT/bin/codex-account")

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
  local home_dir="$ROOT/$account"
  mkdir -p "$home_dir/.codex"
  cat >"$home_dir/.codex/auth.json" <<'EOF'
{"auth_mode":"chatgpt","tokens":{"access_token":"token","refresh_token":"refresh"}}
EOF
  python3 - "$home_dir" "$label" "$email" <<'PY'
import json
import pathlib
import sys

home_dir = pathlib.Path(sys.argv[1])
label = sys.argv[2]
email = sys.argv[3]
(home_dir / ".codex-account.json").write_text(
    json.dumps(
        {
            "label": label,
            "email": email,
        },
        indent=2,
    )
    + "\n"
)
PY
}

write_account \
  "pweter-dot-aideco-at-gmail-dot-com-2" \
  "pweter" \
  "pweter.aideco@gmail.com"
write_account \
  "pweter-dot-aideco-at-gmail-dot-com" \
  "pweter-dot-aideco-at-gmail-dot-com" \
  "pweter.aideco@gmail.com"

resolved="$(find_existing_account_by_email "pweter.aideco@gmail.com")"
if [[ "$resolved" != "pweter-dot-aideco-at-gmail-dot-com-2" ]]; then
  printf 'expected canonical account, got %s\n' "$resolved" >&2
  exit 1
fi

missing="$(find_existing_account_by_email "nobody@example.com" || true)"
if [[ -n "$missing" ]]; then
  printf 'expected no match for missing email, got %s\n' "$missing" >&2
  exit 1
fi

printf 'ok\n'
