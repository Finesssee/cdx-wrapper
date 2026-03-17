# Droid account helpers. Auth stays per-account; shared state is linked by default.

ddx() {
  if [[ $# -eq 0 ]]; then
    droid-account panel
  elif [[ "$1" == "resume" ]]; then
    shift
    droid-account repick-resume "$@"
  else
    droid-account "$@"
  fi
}

ddxlogin() {
  droid-account login "$@"
}

ddxuse() {
  droid-account use "$1"
}

ddxactive() {
  droid-account active
}

ddxtouched() {
  droid-account touched
}

ddxstatus() {
  droid-account status "$1"
}

ddxdoctor() {
  droid-account doctor
}

ddxaudit() {
  droid-account audit
}

ddxshell() {
  droid-account shell "$1"
}

ddxsessions() {
  droid-account sessions "$@"
}

ddxusage() {
  droid-account usage "$@"
}

ddxlive() {
  local tool="${DROID_USAGE_LIVE_TOOL:-${AI_USAGE_LIVE_TOOL:-}}"
  if [[ -z "$tool" ]]; then
    echo "droid live usage tool not configured. Set DROID_USAGE_LIVE_TOOL or AI_USAGE_LIVE_TOOL." >&2
    return 1
  fi
  "$tool" "$@"
}

ddxr() {
  if [[ $# -eq 0 ]]; then
    droid-account repick-resume
  else
    if droid-account resolve "$1" >/dev/null 2>&1; then
      local account="$1"
      shift
      droid-account resume "$account" "$@"
    else
      droid-account smart-resume "$@"
    fi
  fi
}

ddxresume() {
  ddxr "$@"
}

droid() {
  local cmd="${1:-}"
  local selected_account
  selected_account="$(droid-account active 2>/dev/null || true)"

  case "$cmd" in
    help|-h|--help|-v|--version)
      command droid "$@"
      return
      ;;
  esac

  if [[ -n "$selected_account" ]]; then
    case "$cmd" in
      -r|--resume)
        shift
        droid-account smart-resume "$@"
        return
        ;;
      "")
        droid-account "$selected_account"
        return
        ;;
      *)
        droid-account "$selected_account" "$@"
        return
        ;;
    esac
  fi

  command droid "$@"
}
