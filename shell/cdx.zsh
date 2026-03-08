# Codex account helpers. Auth stays per-account; the rest of Codex state is shared.
alias cdxaccount='codex-account'

CDX_DEFAULT_ACCOUNT="${CDX_DEFAULT_ACCOUNT:-finessseorl-at-gmail-dot-com}"

cdx() {
  if [[ $# -eq 0 ]]; then
    codex-account panel
  else
    codex-account "$@"
  fi
}

cdxstatus() {
  codex-account status "$1"
}

cdxlogin() {
  codex-account login "$@"
}

cdxshell() {
  codex-account shell "$1"
}

cdxr() {
  if [[ $# -eq 0 ]]; then
    codex-account pick resume --last
  else
    codex-account resume "$@"
  fi
}

cdxp() {
  if [[ $# -eq 0 ]]; then
    codex-account pick resume
  else
    codex-account "$1" resume "${@:2}"
  fi
}

cdxdoctor() {
  codex-account doctor
}

cdxaudit() {
  codex-account audit
}

cdxpanel() {
  codex-account panel
}

cdxlast() {
  codex-account last
}

codex() {
  local cmd="${1:-}"
  local selected_account
  selected_account="${CDX_DEFAULT_ACCOUNT:-}"
  if [[ -z "$selected_account" ]]; then
    selected_account="$(codex-account last 2>/dev/null || true)"
  fi

  case "$cmd" in
    help|-h|--help|-V|--version|completion|mcp|mcp-server|app-server|features)
      command codex "$@"
      return
      ;;
  esac

  if [[ -n "$selected_account" ]]; then
    case "$cmd" in
      resume)
        shift
        codex-account resume "$selected_account" "$@"
        return
        ;;
      ""|exec|review|login|logout|fork|cloud)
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
