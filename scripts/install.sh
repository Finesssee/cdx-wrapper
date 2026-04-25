#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
HOST_HOME="${REAL_HOME:-$HOME}"
BIN_DIR="${CDX_WRAPPER_BIN_DIR:-${HOST_HOME}/.local/bin}"
CODEX_ACCOUNT_BIN="${REPO_DIR}/target/release/codex-account"
SESSION_BIN="${BIN_DIR}/codex-session"
MCP_JANITOR_LABEL="cdx-wrapper.mcp-janitor"
MCP_JANITOR_LOG_FILE="${HOST_HOME}/.codex/log/mcp-janitor.log"
MCP_JANITOR_INTERVAL_SECONDS="${CDX_MCP_JANITOR_INTERVAL_SECONDS:-900}"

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
  --bin codex-account \
  --bin codex-auth \
  --bin codex-session \
  --bin cdx-panel \
  --bin droid-account

if [[ ! -x "${CODEX_ACCOUNT_BIN}" ]]; then
  printf 'missing built codex-account binary at %s\n' "${CODEX_ACCOUNT_BIN}" >&2
  exit 1
fi

"${CODEX_ACCOUNT_BIN}" install "$@"

if [[ -f "${SCRIPT_DIR}/launch-agent-helper.sh" ]]; then
  . "${SCRIPT_DIR}/launch-agent-helper.sh"
fi

if [[ "${CDX_WRAPPER_DISABLE_MCP_JANITOR:-0}" == "1" ]]; then
  if command -v remove_launch_agent >/dev/null 2>&1; then
    remove_launch_agent "${MCP_JANITOR_LABEL}"
  fi
  printf 'MCP janitor LaunchAgent disabled by CDX_WRAPPER_DISABLE_MCP_JANITOR=1\n'
elif [[ "$OSTYPE" == darwin* ]] && command -v launchctl >/dev/null 2>&1 && command -v write_periodic_launch_agent_plist >/dev/null 2>&1; then
  PLIST_PATH="$(write_periodic_launch_agent_plist "${MCP_JANITOR_LABEL}" "${MCP_JANITOR_LOG_FILE}" "${MCP_JANITOR_INTERVAL_SECONDS}" "${SESSION_BIN}" cleanup-stale-mcp --quiet --trigger-source periodic --require-consecutive-stale)"
  restart_launch_agent "${MCP_JANITOR_LABEL}" "${PLIST_PATH}"
  printf 'Installed MCP janitor LaunchAgent: %s\n' "${PLIST_PATH}"
else
  printf 'Skipped MCP janitor LaunchAgent install on this platform.\n'
fi
