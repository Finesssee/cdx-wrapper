#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

cd "$REPO_DIR"

if ! command -v cargo >/dev/null 2>&1; then
  printf 'cargo is required to install cdx-wrapper from source\n' >&2
  exit 1
fi

cargo build --manifest-path "${REPO_DIR}/Cargo.toml" --release \
  --bin codex-account \
  --bin codex-auth \
  --bin codex-session \
  --bin cdx-panel \
  --bin droid-account

exec "${REPO_DIR}/target/release/codex-account" install
