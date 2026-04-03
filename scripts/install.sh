#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
HOST_HOME="${REAL_HOME:-$HOME}"
BIN_DIR="${CDX_WRAPPER_BIN_DIR:-${HOST_HOME}/.local/bin}"
WRAPPER_LINK="${BIN_DIR}/codex-account"
WRAPPER_RUST_BIN="${REPO_DIR}/target/release/codex-account"
CDX_LINK="${BIN_DIR}/cdx"
CDX_SCRIPT="${REPO_DIR}/bin/cdx"
CDXR_LINK="${BIN_DIR}/cdxr"
CDXR_SCRIPT="${REPO_DIR}/bin/cdxr"
AUTH_LINK="${BIN_DIR}/codex-auth"
AUTH_RUST_BIN="${REPO_DIR}/target/release/codex-auth"
SESSION_LINK="${BIN_DIR}/codex-session"
SESSION_RUST_BIN="${REPO_DIR}/target/release/codex-session"
DROID_WRAPPER_LINK="${BIN_DIR}/droid-account"
DROID_WRAPPER_RUST_BIN="${REPO_DIR}/target/release/droid-account"
PANEL_LINK="${BIN_DIR}/cdx-panel"
PANEL_RUST_BIN="${REPO_DIR}/target/release/cdx-panel"
MCP_JANITOR_LABEL="cdx-wrapper.mcp-janitor"
MCP_JANITOR_LOG_FILE="${HOST_HOME}/.codex/log/mcp-janitor.log"
MCP_JANITOR_INTERVAL_SECONDS="${CDX_MCP_JANITOR_INTERVAL_SECONDS:-900}"
SOURCE_BLOCK_START="# >>> cdx-wrapper >>>"
SOURCE_BLOCK_END="# <<< cdx-wrapper <<<"
SOURCE_LINE="source ${REPO_DIR}/shell/cdx.zsh"
PATH_LINE="export PATH=\"${BIN_DIR}:\$PATH\""

detect_shell_rc() {
  if [[ -n "${CDX_WRAPPER_RC_FILE:-}" ]]; then
    printf '%s\n' "$CDX_WRAPPER_RC_FILE"
    return
  fi

  local shell_name=""
  if [[ -n "${SHELL:-}" ]]; then
    shell_name="$(basename "$SHELL")"
  fi

  case "$shell_name" in
    zsh)
      printf '%s/.zshrc\n' "$HOST_HOME"
      ;;
    bash)
      printf '%s/.bashrc\n' "$HOST_HOME"
      ;;
    *)
      if [[ -f "${HOST_HOME}/.zshrc" ]]; then
        printf '%s/.zshrc\n' "$HOST_HOME"
      elif [[ -f "${HOST_HOME}/.bashrc" ]]; then
        printf '%s/.bashrc\n' "$HOST_HOME"
      else
        printf '%s/.zshrc\n' "$HOST_HOME"
      fi
      ;;
  esac
}

SHELL_RC="$(detect_shell_rc)"

if [[ -f "${SCRIPT_DIR}/launch-agent-helper.sh" ]]; then
  . "${SCRIPT_DIR}/launch-agent-helper.sh"
fi

mkdir -p "$BIN_DIR"

if command -v cargo >/dev/null 2>&1 && [[ -f "${REPO_DIR}/Cargo.toml" ]]; then
  cargo build --manifest-path "${REPO_DIR}/Cargo.toml" --release --bin codex-account --bin codex-auth --bin codex-session --bin cdx-panel --bin droid-account
fi

if [[ -x "$WRAPPER_RUST_BIN" ]]; then
  ln -sfn "$WRAPPER_RUST_BIN" "$WRAPPER_LINK"
else
  ln -sfn "${REPO_DIR}/bin/codex-account" "$WRAPPER_LINK"
fi
ln -sfn "$CDX_SCRIPT" "$CDX_LINK"
ln -sfn "$CDXR_SCRIPT" "$CDXR_LINK"
if [[ -x "$AUTH_RUST_BIN" ]]; then
  ln -sfn "$AUTH_RUST_BIN" "$AUTH_LINK"
else
  ln -sfn "${REPO_DIR}/bin/codex-auth" "$AUTH_LINK"
fi
if [[ -x "$SESSION_RUST_BIN" ]]; then
  ln -sfn "$SESSION_RUST_BIN" "$SESSION_LINK"
else
  ln -sfn "${REPO_DIR}/bin/codex-session" "$SESSION_LINK"
fi
if [[ -x "$DROID_WRAPPER_RUST_BIN" ]]; then
  ln -sfn "$DROID_WRAPPER_RUST_BIN" "$DROID_WRAPPER_LINK"
else
  ln -sfn "${REPO_DIR}/bin/droid-account" "$DROID_WRAPPER_LINK"
fi
if [[ -x "$PANEL_RUST_BIN" ]]; then
  ln -sfn "$PANEL_RUST_BIN" "$PANEL_LINK"
else
  ln -sfn "${REPO_DIR}/bin/cdx-panel" "$PANEL_LINK"
fi

touch "$SHELL_RC"

python3 - "$SHELL_RC" "$SOURCE_BLOCK_START" "$PATH_LINE" "$SOURCE_LINE" "$SOURCE_BLOCK_END" <<'PY'
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
start, path_line, source_line, end = sys.argv[2:6]
block = f"{start}\n{path_line}\n{source_line}\n{end}\n"
content = path.read_text() if path.exists() else ""

if start in content and end in content:
    before, rest = content.split(start, 1)
    _, after = rest.split(end, 1)
    content = before.rstrip("\n") + "\n\n" + block + after.lstrip("\n")
else:
    content = content.rstrip("\n")
    if content:
        content += "\n\n"
    content += block

path.write_text(content)
PY

printf 'Installed cdx-wrapper from %s\n' "$REPO_DIR"
if [[ -x "$WRAPPER_RUST_BIN" ]]; then
  printf 'Linked wrapper: %s -> %s\n' "$WRAPPER_LINK" "$WRAPPER_RUST_BIN"
else
  printf 'Linked wrapper: %s -> %s\n' "$WRAPPER_LINK" "${REPO_DIR}/bin/codex-account"
fi
printf 'Linked wrapper: %s -> %s\n' "$CDX_LINK" "$CDX_SCRIPT"
printf 'Linked wrapper: %s -> %s\n' "$CDXR_LINK" "$CDXR_SCRIPT"
if [[ -x "$AUTH_RUST_BIN" ]]; then
  printf 'Linked wrapper: %s -> %s\n' "$AUTH_LINK" "$AUTH_RUST_BIN"
else
  printf 'Linked wrapper: %s -> %s\n' "$AUTH_LINK" "${REPO_DIR}/bin/codex-auth"
fi
if [[ -x "$SESSION_RUST_BIN" ]]; then
  printf 'Linked wrapper: %s -> %s\n' "$SESSION_LINK" "$SESSION_RUST_BIN"
else
  printf 'Linked wrapper: %s -> %s\n' "$SESSION_LINK" "${REPO_DIR}/bin/codex-session"
fi
if [[ -x "$DROID_WRAPPER_RUST_BIN" ]]; then
  printf 'Linked wrapper: %s -> %s\n' "$DROID_WRAPPER_LINK" "$DROID_WRAPPER_RUST_BIN"
else
  printf 'Linked wrapper: %s -> %s\n' "$DROID_WRAPPER_LINK" "${REPO_DIR}/bin/droid-account"
fi
if [[ -x "$PANEL_RUST_BIN" ]]; then
  printf 'Linked wrapper: %s -> %s\n' "$PANEL_LINK" "$PANEL_RUST_BIN"
else
  printf 'Linked wrapper: %s -> %s\n' "$PANEL_LINK" "${REPO_DIR}/bin/cdx-panel"
fi
printf 'Updated shell rc: %s\n' "$SHELL_RC"

if [[ "${CDX_WRAPPER_DISABLE_MCP_JANITOR:-0}" == "1" ]]; then
  if command -v remove_launch_agent >/dev/null 2>&1; then
    remove_launch_agent "$MCP_JANITOR_LABEL"
  fi
  printf 'MCP janitor LaunchAgent disabled by CDX_WRAPPER_DISABLE_MCP_JANITOR=1\n'
elif [[ "$OSTYPE" == darwin* ]] && command -v launchctl >/dev/null 2>&1 && command -v write_periodic_launch_agent_plist >/dev/null 2>&1; then
  PLIST_PATH="$(write_periodic_launch_agent_plist "$MCP_JANITOR_LABEL" "$MCP_JANITOR_LOG_FILE" "$MCP_JANITOR_INTERVAL_SECONDS" "$SESSION_LINK" cleanup-stale-mcp --quiet --trigger-source periodic --require-consecutive-stale)"
  restart_launch_agent "$MCP_JANITOR_LABEL" "$PLIST_PATH"
  printf 'Installed MCP janitor LaunchAgent: %s\n' "$PLIST_PATH"
else
  printf 'Skipped MCP janitor LaunchAgent install on this platform.\n'
fi

printf 'Run: source %s\n' "$SHELL_RC"
printf 'Override defaults with CDX_WRAPPER_BIN_DIR or CDX_WRAPPER_RC_FILE if needed.\n'
