#!/usr/bin/env bash
# Run all e2e tests (except live smoke test) and report results.
set -uo pipefail

E2E_DIR="$(cd "$(dirname "$0")" && pwd)"
TOTAL=0
PASSED=0
FAILED=0
FAILURES=""

run_test() {
  local script="$1"
  local name
  name="$(basename "$script" .sh)"
  TOTAL=$((TOTAL + 1))
  printf '\n--- %s ---\n' "$name"
  if bash "$script"; then
    PASSED=$((PASSED + 1))
  else
    FAILED=$((FAILED + 1))
    FAILURES="$FAILURES  $name\n"
  fi
}

# Stub-based tests
run_test "$E2E_DIR/test_cdx_launches_with_correct_account.sh"
run_test "$E2E_DIR/test_cdx_no_accounts_fails_gracefully.sh"
run_test "$E2E_DIR/test_codex_account_list.sh"
run_test "$E2E_DIR/test_account_isolation.sh"

# Live smoke test — only if explicitly requested
if [ "${RUN_LIVE_TESTS:-}" = "1" ]; then
  run_test "$E2E_DIR/test_cdx_status_shows_account.sh"
fi

printf '\n=== E2E Results: %d/%d passed ===' "$PASSED" "$TOTAL"
if [ "$FAILED" -gt 0 ]; then
  printf '\nFailed:\n%b' "$FAILURES"
  exit 1
else
  printf '\n'
  exit 0
fi
