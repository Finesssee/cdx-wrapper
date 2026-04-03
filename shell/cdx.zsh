__CDX_WRAPPER_SHELL_DIR="${CDX_WRAPPER_SHELL_DIR:-$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]:-$0}")" && pwd)}"

if [[ -z "${__DDX_WRAPPER_LOADED:-}" ]]; then
  __DDX_WRAPPER_LOADED=1
  if [[ -f "${__CDX_WRAPPER_SHELL_DIR}/ddx.zsh" ]]; then
    source "${__CDX_WRAPPER_SHELL_DIR}/ddx.zsh"
  fi
fi

codex() {
  local cmd="${1:-}"
  local selected_account
  selected_account="$(codex-account active 2>/dev/null || true)"

  case "$cmd" in
    help|-h|--help|-V|--version|completion|mcp|mcp-server|features)
      command codex "$@"
      return
      ;;
  esac

  if [[ -n "$selected_account" ]]; then
    case "$cmd" in
      ""|exec|review|login|logout|fork|cloud|app-server)
        codex-account "$selected_account" "$@"
        return
        ;;
      -*)
        codex-account "$selected_account" "$@"
        return
        ;;
    esac
  fi

  command codex "$@"
}
