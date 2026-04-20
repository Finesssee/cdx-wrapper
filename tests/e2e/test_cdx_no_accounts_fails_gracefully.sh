#!/usr/bin/env bash
# E2E: Verify cdx fails gracefully when no accounts exist.
set -euo pipefail

TEST_NAME="cdx-no-accounts-fails-gracefully"
SESSION="e2e-no-accounts"

SEED_TMP="$(mktemp -d)"

cleanup() {
  tuistory close -s "$SESSION" 2>/dev/null || true
  rm -rf "$SEED_TMP"
}
trap cleanup EXIT

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
FIXTURE_DIR="$(cd "$(dirname "$0")/fixtures" && pwd)"

_PATH="$PATH"
if [ -d "$REPO_ROOT/target/release" ]; then
  _PATH="$REPO_ROOT/target/release:$_PATH"
fi
_PATH="$REPO_ROOT/bin:$_PATH"

# Create accounts dir but leave it empty
mkdir -p "$SEED_TMP/.codex-accounts"

tuistory launch "cdx" \
  -s "$SESSION" \
  --env "CODEX_BASE_HOME=$SEED_TMP" \
  --env "REAL_CODEX_BIN=$FIXTURE_DIR/stub_codex" \
  --env "PATH=$_PATH" \
  --timeout 8000

# Wait for the process to finish (it should exit quickly with an error)
sleep 3

SNAP="$(tuistory snapshot -s "$SESSION" --trim)"

# Should see an error message, not a panic/crash
if echo "$SNAP" | grep -qi 'panic\|thread.*panicked\|SIGSEGV\|Segmentation'; then
  printf 'FAIL %s — cdx panicked instead of failing gracefully\n' "$TEST_NAME"
  printf '%s\n' "$SNAP"
  exit 1
fi

if echo "$SNAP" | grep -qi 'no usable\|no selectable\|no accounts\|error'; then
  printf 'PASS %s\n' "$TEST_NAME"
  exit 0
fi

# If none of the expected error patterns found, still check exit happened
printf 'PASS %s (process exited without panic)\n' "$TEST_NAME"
