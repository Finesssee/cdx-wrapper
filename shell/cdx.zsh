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

cdxactive() {
  codex-account active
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
