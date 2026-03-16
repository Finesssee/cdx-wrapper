#!/usr/bin/env bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
HOST_HOME="${REAL_HOME:-$HOME}"
BIN_DIR="${CDX_WRAPPER_BIN_DIR:-${HOST_HOME}/.local/bin}"
WRAPPER_LINK="${BIN_DIR}/codex-account"
AUTH_LINK="${BIN_DIR}/codex-auth"
SESSION_LINK="${BIN_DIR}/codex-session"
DROID_WRAPPER_LINK="${BIN_DIR}/droid-account"
PANEL_LINK="${BIN_DIR}/cdx-panel"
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

mkdir -p "$BIN_DIR"
ln -sfn "${REPO_DIR}/bin/codex-account" "$WRAPPER_LINK"
ln -sfn "${REPO_DIR}/bin/codex-auth" "$AUTH_LINK"
ln -sfn "${REPO_DIR}/bin/codex-session" "$SESSION_LINK"
ln -sfn "${REPO_DIR}/bin/droid-account" "$DROID_WRAPPER_LINK"
ln -sfn "${REPO_DIR}/bin/cdx-panel" "$PANEL_LINK"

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
printf 'Linked wrapper: %s -> %s\n' "$WRAPPER_LINK" "${REPO_DIR}/bin/codex-account"
printf 'Linked wrapper: %s -> %s\n' "$AUTH_LINK" "${REPO_DIR}/bin/codex-auth"
printf 'Linked wrapper: %s -> %s\n' "$SESSION_LINK" "${REPO_DIR}/bin/codex-session"
printf 'Linked wrapper: %s -> %s\n' "$DROID_WRAPPER_LINK" "${REPO_DIR}/bin/droid-account"
printf 'Linked wrapper: %s -> %s\n' "$PANEL_LINK" "${REPO_DIR}/bin/cdx-panel"
printf 'Updated shell rc: %s\n' "$SHELL_RC"
printf 'Run: source %s\n' "$SHELL_RC"
printf 'Override defaults with CDX_WRAPPER_BIN_DIR or CDX_WRAPPER_RC_FILE if needed.\n'
