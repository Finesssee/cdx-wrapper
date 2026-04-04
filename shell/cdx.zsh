__CDX_WRAPPER_SHELL_DIR="${CDX_WRAPPER_SHELL_DIR:-$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]:-$0}")" && pwd)}"

if [[ -z "${__DDX_WRAPPER_LOADED:-}" ]]; then
  __DDX_WRAPPER_LOADED=1
  if [[ -f "${__CDX_WRAPPER_SHELL_DIR}/ddx.zsh" ]]; then
    source "${__CDX_WRAPPER_SHELL_DIR}/ddx.zsh"
  fi
fi

unset -f cdx cdxr cdxresume cdxp cdxstatus cdxquota cdxq cdxusage cdxu cdxlive aiusage aiu cdxlogin cdxshell cdxsessions cdxdoctor cdxactive cdxuse cdxtouched cdxaudit cdxpanel cdxfav cdxclone cdxexport cdximport cdxremove cdxlast cdxauth cdxmirror cdxhot cdxowner cdxbootstrap cdxaccount cdxauthbin 2>/dev/null || true
unalias cdx cdxr cdxresume cdxp cdxstatus cdxquota cdxq cdxusage cdxu cdxlive aiusage aiu cdxlogin cdxshell cdxsessions cdxdoctor cdxactive cdxuse cdxtouched cdxaudit cdxpanel cdxfav cdxclone cdxexport cdximport cdxremove cdxlast cdxauth cdxmirror cdxhot cdxowner cdxbootstrap cdxaccount cdxauthbin 2>/dev/null || true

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
