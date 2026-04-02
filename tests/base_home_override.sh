#!/usr/bin/env bash

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

ROOT_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$ROOT_DIR"
}
trap cleanup EXIT

export CODEX_BASE_HOME="$ROOT_DIR/custom-home"

# Load function definitions without triggering the CLI dispatch at the end.
# shellcheck source=/dev/null
source <(awk '/^cmd="\$\{1:-\}"/ { exit } { print }' "$REPO_ROOT/bin/codex-account")

if [[ "$BASE_HOME" != "$CODEX_BASE_HOME" ]]; then
  printf 'expected BASE_HOME=%s, got %s\n' "$CODEX_BASE_HOME" "$BASE_HOME" >&2
  exit 1
fi

if [[ "$ROOT" != "$CODEX_BASE_HOME/.codex-accounts" ]]; then
  printf 'expected ROOT=%s/.codex-accounts, got %s\n' "$CODEX_BASE_HOME" "$ROOT" >&2
  exit 1
fi

printf 'ok\n'
