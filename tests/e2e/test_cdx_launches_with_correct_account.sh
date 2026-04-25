#!/usr/bin/env bash
# E2E: Verify cdx launches with the correct account key, shared home, and file-auth override.
set -euo pipefail

TEST_NAME="cdx-launches-with-correct-account"
SESSION="e2e-cdx-launch"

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

if ! echo "$SNAP" | grep -q 'CDX_ACCOUNT_KEY='; then
  printf 'FAIL %s — CDX_ACCOUNT_KEY not found in output\n' "$TEST_NAME"
  printf '%s\n' "$SNAP"
  exit 1
fi

ACCOUNT_KEY="$(echo "$SNAP" | grep 'CDX_ACCOUNT_KEY=' | head -1 | cut -d= -f2)"
if [ -z "$ACCOUNT_KEY" ] || [ "$ACCOUNT_KEY" = "<unset>" ]; then
  printf 'FAIL %s — CDX_ACCOUNT_KEY is empty or unset\n' "$TEST_NAME"
  exit 1
fi

if ! echo "$SNAP" | grep -q "CODEX_HOME=$CODEX_BASE_HOME/.codex-cli"; then
  printf 'FAIL %s — CODEX_HOME should be wrapper CLI home\n' "$TEST_NAME"
  printf '%s\n' "$SNAP"
  exit 1
fi

if ! echo "$SNAP" | grep -q 'cli_auth_credentials_store="file"'; then
  printf 'FAIL %s — missing forced file auth override\n' "$TEST_NAME"
  printf '%s\n' "$SNAP"
  exit 1
fi

printf 'PASS %s\n' "$TEST_NAME"
