#!/usr/bin/env bash
# E2E: Live smoke test — launch real cdx, type /status, verify output.
# REQUIRES: real codex accounts and network access. Do NOT run in CI.
set -euo pipefail

TEST_NAME="cdx-status-shows-account"
SESSION="e2e-status"

cleanup() {
  tuistory close -s "$SESSION" 2>/dev/null || true
}
trap cleanup EXIT

printf '[INFO] %s: this is a live smoke test using real accounts and network\n' "$TEST_NAME"

# Use real accounts — do NOT override CODEX_BASE_HOME or REAL_CODEX_BIN
tuistory launch "cdx" \
  -s "$SESSION" \
  --cols 150 --rows 45 \
  --timeout 20000

# Wait for the codex prompt to appear (generous timeout for real startup)
tuistory wait "/[>$%]/" -s "$SESSION" --timeout 20000 || true
sleep 2

tuistory type "/status" -s "$SESSION"
tuistory press enter -s "$SESSION"

tuistory wait "Account:" -s "$SESSION" --timeout 15000

SNAP="$(tuistory snapshot -s "$SESSION" --trim)"

PASS=true
for FIELD in "Account" "Model" "Session"; do
  if ! echo "$SNAP" | grep -qi "$FIELD"; then
    printf 'FAIL %s — /status output missing field: %s\n' "$TEST_NAME" "$FIELD"
    PASS=false
  fi
done

tuistory type "/exit" -s "$SESSION"
tuistory press enter -s "$SESSION"
sleep 1

if [ "$PASS" = true ]; then
  printf 'PASS %s\n' "$TEST_NAME"
else
  printf '%s\n' "$SNAP"
  exit 1
fi
