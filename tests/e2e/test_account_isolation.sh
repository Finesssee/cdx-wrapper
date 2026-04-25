#!/usr/bin/env bash
# E2E: Verify account isolation — normal cdx launch uses shared ~/.codex and leaves CODEX_HOME unset.
set -euo pipefail

TEST_NAME="account-isolation"
SESSION="e2e-isolation"

FIXTURE_DIR="$(cd "$(dirname "$0")/fixtures" && pwd)"
source "$FIXTURE_DIR/seed_accounts.sh"
SEED_TMP="$CODEX_BASE_HOME"

cleanup() {
  tuistory close -s "$SESSION" 2>/dev/null || true
  rm -rf "$SEED_TMP"
}
trap cleanup EXIT

tuistory launch "cdx" \
  -s "$SESSION" \
  --env "CODEX_BASE_HOME=$CODEX_BASE_HOME" \
  --env "REAL_CODEX_BIN=$REAL_CODEX_BIN" \
  --env "PATH=$PATH" \
  --timeout 8000

tuistory wait "STUB_CODEX_READY" -s "$SESSION" --timeout 8000

SNAP="$(tuistory snapshot -s "$SESSION" --trim)"

CODEX_HOME_LINE="$(echo "$SNAP" | grep 'CODEX_HOME=' | head -1)"
CODEX_HOME_VAL="${CODEX_HOME_LINE#CODEX_HOME=}"

ACCOUNT_KEY="$(echo "$SNAP" | grep 'CDX_ACCOUNT_KEY=' | head -1 | cut -d= -f2)"

if [ "$CODEX_HOME_VAL" != "<unset>" ]; then
  printf 'FAIL %s — CODEX_HOME should be unset for shared-home launch, got %s\n' \
    "$TEST_NAME" "$CODEX_HOME_VAL"
  exit 1
fi

if [ -d "$CODEX_BASE_HOME/.codex-cdx" ]; then
  printf 'FAIL %s — .codex-cdx should not be created by normal launch\n' "$TEST_NAME"
  find "$CODEX_BASE_HOME/.codex-cdx" -maxdepth 3 -print
  exit 1
fi

printf 'PASS %s\n' "$TEST_NAME"
