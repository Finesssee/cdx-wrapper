# Codex account helpers. Auth stays per-account; the rest of Codex state is shared.
alias cdxaccount='codex-account'
alias cdxauthbin='codex-auth'

__CDX_WRAPPER_SHELL_DIR="${CDX_WRAPPER_SHELL_DIR:-$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]:-$0}")" && pwd)}"

# Auto-detect cli-proxy-plus quota/usage tools if not already set
if [[ -z "${CODEX_QUOTA_TOOL:-}" ]]; then
  __CDX_CLIPROXY_DIR="${CLIPROXY_HOME:-$(cd -- "${__CDX_WRAPPER_SHELL_DIR}/../.." 2>/dev/null && pwd)/cli-proxy-plus}"
  if [[ -x "${__CDX_CLIPROXY_DIR}/codex-usage" ]]; then
    export CODEX_QUOTA_TOOL="${__CDX_CLIPROXY_DIR}/codex-usage"
    export CODEX_USAGE_CACHE_FILE="${CODEX_USAGE_CACHE_FILE:-${__CDX_CLIPROXY_DIR}/logs/codex-usage.latest.json}"
    [[ -n "${AI_USAGE_TOOL:-}" ]] || export AI_USAGE_TOOL="${__CDX_CLIPROXY_DIR}/ai-usage"
    [[ -n "${AI_USAGE_LIVE_TOOL:-}" ]] || export AI_USAGE_LIVE_TOOL="${__CDX_CLIPROXY_DIR}/ai-usage-live"
  fi
  unset __CDX_CLIPROXY_DIR
fi

if [[ -z "${__DDX_WRAPPER_LOADED:-}" ]]; then
  __DDX_WRAPPER_LOADED=1
  if [[ -f "${__CDX_WRAPPER_SHELL_DIR}/ddx.zsh" ]]; then
    source "${__CDX_WRAPPER_SHELL_DIR}/ddx.zsh"
  fi
fi

cdx() {
  if [[ $# -eq 0 ]]; then
    codex-account panel
  elif [[ "$1" == "resume" ]]; then
    shift
    codex-account repick-resume "$@"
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

cdxauth() {
  codex-auth "$@"
}

cdxmirror() {
  codex-auth mirror-base "$@"
}

cdxhot() {
  codex-auth hot "$@"
}

cdxowner() {
  codex-auth owner "$@"
}

cdxbootstrap() {
  codex-auth bootstrap-import "$@"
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
    help|-h|--help|-V|--version|completion|mcp|mcp-server|features)
      command codex "$@"
      return
      ;;
  esac

  if [[ -n "$selected_account" ]]; then
    case "$cmd" in
      resume)
        shift
        codex-account smart-resume "$@"
        return
        ;;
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
