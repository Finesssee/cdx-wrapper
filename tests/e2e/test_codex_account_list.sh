#!/usr/bin/env bash
# E2E: Verify codex-account list shows seeded accounts.
set -euo pipefail

TEST_NAME="codex-account-list"
SESSION="e2e-account-list"

FIXTURE_DIR="$(cd "$(dirname "$0")/fixtures" && pwd)"
source "$FIXTURE_DIR/seed_accounts.sh"
SEED_TMP="$CODEX_BASE_HOME"

cleanup() {
  tuistory close -s "$SESSION" 2>/dev/null || true
  rm -rf "$SEED_TMP"
}
trap cleanup EXIT

tuistory launch "codex-account list" \
  -s "$SESSION" \
  --env "CODEX_BASE_HOME=$CODEX_BASE_HOME" \
  --env "PATH=$PATH" \
  --timeout 8000

sleep 3

SNAP="$(tuistory snapshot -s "$SESSION" --trim)"

FOUND=0
# Check for either the account key or the label/email
if echo "$SNAP" | grep -qi 'alice'; then
  FOUND=$((FOUND + 1))
fi
if echo "$SNAP" | grep -qi 'bob'; then
  FOUND=$((FOUND + 1))
fi

if [ "$FOUND" -ge 2 ]; then
  printf 'PASS %s\n' "$TEST_NAME"
else
  printf 'FAIL %s — expected both account keys in output (found %d/2)\n' "$TEST_NAME" "$FOUND"
  printf '%s\n' "$SNAP"
  exit 1
fi
