#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
HOST_HOME="${REAL_HOME:-$HOME}"
BIN_DIR="${CDX_WRAPPER_BIN_DIR:-${HOST_HOME}/.local/bin}"
CODEX_ACCOUNT_BIN="${REPO_DIR}/target/release/codex-account"

if ! command -v cargo >/dev/null 2>&1; then
  printf 'install.sh needs cargo available so it can build codex-account first.\n' >&2
  exit 127
fi

cargo build \
  --manifest-path "${REPO_DIR}/Cargo.toml" \
  --release \
  --bin cdx \
  --bin cdxr \
  --bin cdxlogin \
  --bin cdxusage \
  --bin codex-account

if [[ ! -x "${CODEX_ACCOUNT_BIN}" ]]; then
  printf 'missing built codex-account binary at %s\n' "${CODEX_ACCOUNT_BIN}" >&2
  exit 1
fi

"${CODEX_ACCOUNT_BIN}" install "$@"
