# Codex account helpers. Auth stays per-account; the rest of Codex state is shared.
alias cdxaccount='codex-account'
alias cdxauthbin='codex-auth'

__CDX_WRAPPER_SHELL_DIR="${CDX_WRAPPER_SHELL_DIR:-$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]:-$0}")" && pwd)}"

# Auto-detect split cli-proxy-plus repo/state layout if not already set.
__CDX_CLIPROXY_STATE_DIR="${CLIPROXY_STATE_HOME:-${__CDX_BASE_HOME}/cli-proxy-plus}"
__CDX_CLIPROXY_REPO_DIR="${CLIPROXY_REPO_HOME:-${__CDX_BASE_HOME}/Developer/cli-proxy-plus}"
if [[ ! -x "${__CDX_CLIPROXY_REPO_DIR}/codex-usage" && -x "${__CDX_CLIPROXY_STATE_DIR}/codex-usage" ]]; then
  __CDX_CLIPROXY_REPO_DIR="${__CDX_CLIPROXY_STATE_DIR}"
fi
if [[ ! -d "${__CDX_CLIPROXY_STATE_DIR}/logs" && -d "${__CDX_CLIPROXY_REPO_DIR}/logs" ]]; then
  __CDX_CLIPROXY_STATE_DIR="${__CDX_CLIPROXY_REPO_DIR}"
fi
if [[ -z "${CODEX_QUOTA_TOOL:-}" && -x "${__CDX_CLIPROXY_REPO_DIR}/codex-usage" ]]; then
  export CODEX_QUOTA_TOOL="${__CDX_CLIPROXY_REPO_DIR}/codex-usage"
fi
if [[ -z "${CODEX_USAGE_CACHE_FILE:-}" && -d "${__CDX_CLIPROXY_STATE_DIR}/logs" ]]; then
  export CODEX_USAGE_CACHE_FILE="${__CDX_CLIPROXY_STATE_DIR}/logs/codex-usage.latest.json"
fi
if [[ -z "${AI_USAGE_TOOL:-}" && -x "${__CDX_CLIPROXY_REPO_DIR}/ai-usage" ]]; then
  export AI_USAGE_TOOL="${__CDX_CLIPROXY_REPO_DIR}/ai-usage"
fi
if [[ -z "${AI_USAGE_LIVE_TOOL:-}" && -x "${__CDX_CLIPROXY_REPO_DIR}/ai-usage-live" ]]; then
  export AI_USAGE_LIVE_TOOL="${__CDX_CLIPROXY_REPO_DIR}/ai-usage-live"
fi
unset __CDX_CLIPROXY_STATE_DIR
unset __CDX_CLIPROXY_REPO_DIR

if [[ -z "${__DDX_WRAPPER_LOADED:-}" ]]; then
  __DDX_WRAPPER_LOADED=1
  if [[ -f "${__CDX_WRAPPER_SHELL_DIR}/ddx.zsh" ]]; then
    source "${__CDX_WRAPPER_SHELL_DIR}/ddx.zsh"
  fi
fi

cdx() {
  if [[ $# -eq 0 ]]; then
    codex-account pick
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
    codex-account smart-resume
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
