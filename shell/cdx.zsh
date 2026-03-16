# Codex account helpers. Auth stays per-account; the rest of Codex state is shared.
alias cdxaccount='codex-account'
alias cdxauthbin='codex-auth'

__CDX_WRAPPER_SHELL_DIR="${CDX_WRAPPER_SHELL_DIR:-$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]:-$0}")" && pwd)}"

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

strproxy() {
  "${CLIPROXY_HOME:-$HOME/cli-proxy-plus}/start-proxy-bg.sh" "$@"
}

ampproxy() {
  local base_home cliproxy_home config port proxy_key
  base_home="${REAL_HOME:-$HOME}"
  cliproxy_home="${CLIPROXY_HOME:-$base_home/cli-proxy-plus}"
  config="${cliproxy_home}/config.yaml"

  if [[ ! -f "$config" ]]; then
    echo "missing proxy config: $config" >&2
    return 1
  fi

  port="$(python3 - "$config" <<'PY'
import re, sys
text = open(sys.argv[1], 'r', encoding='utf-8').read()
m = re.search(r"(?m)^port:\s*([0-9]+)\s*$", text)
print(m.group(1) if m else "8317")
PY
)"

  proxy_key="$(python3 - "$config" <<'PY'
import re, sys
text = open(sys.argv[1], 'r', encoding='utf-8').read()
m = re.search(r"(?m)^\s*-\s*'([^']+)'\s*$", text)
if not m:
    raise SystemExit(1)
print(m.group(1))
PY
)" || {
    echo "could not read proxy api key from $config" >&2
    return 1
  }

  AMP_URL="http://127.0.0.1:${port}" AMP_API_KEY="$proxy_key" command amp "$@"
}

ampx() {
  ampproxy "$@"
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
        codex-account smart-resume "$@"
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
