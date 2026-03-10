# Codex account helpers. Auth stays per-account; the rest of Codex state is shared.
alias cdxaccount='codex-account'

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

cdxquota() {
  codex-account quota "$@"
}

cdxq() {
  codex-account quota "$@"
}

cdxusage() {
  codex-account usage "$@"
}

cdxu() {
  codex-account usage "$@"
}

cdxlive() {
  codex-account usage --live "$@"
}

aiusage() {
  codex-account usage "$@"
}

aiu() {
  codex-account usage --live "$@"
}

strproxy() {
  "${CLIPROXY_HOME:-$HOME/cli-proxy-plus}/start-proxy-bg.sh" "$@"
}

cdxlogin() {
  codex-account login "$@"
}

cdxshell() {
  codex-account shell "$1"
}

cdxr() {
  if [[ $# -eq 0 ]]; then
    codex-account repick-resume
  else
    if codex-account resolve "$1" >/dev/null 2>&1; then
      local account="$1"
      shift
      if [[ $# -eq 0 ]]; then
        codex-account resume "$account"
      else
        codex-account resume "$account" "$@"
      fi
    else
      codex-account smart-resume "$@"
    fi
  fi
}

cdxresume() {
  cdxr "$@"
}

cdxp() {
  if [[ $# -eq 0 ]]; then
    codex-account pick resume
  else
    codex-account "$1" resume "${@:2}"
  fi
}

cdxsessions() {
  codex-account sessions "$@"
}

cdxdoctor() {
  codex-account doctor
}

cdxactive() {
  codex-account active
}

cdxuse() {
  codex-account use "$1"
}

cdxtouched() {
  codex-account touched
}

cdxaudit() {
  codex-account audit
}

cdxpanel() {
  codex-account panel
}

cdxfav() {
  codex-account favorite "$@"
}

cdxclone() {
  codex-account clone "$@"
}

cdxexport() {
  codex-account export "$@"
}

cdximport() {
  codex-account import "$@"
}

cdxremove() {
  codex-account remove "$@"
}

cdxlast() {
  codex-account last
}

codex() {
  local cmd="${1:-}"
  local selected_account
  selected_account="$(codex-account active 2>/dev/null || true)"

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
