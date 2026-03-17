#!/bin/sh
set -eu

HOST_HOME="${REAL_HOME:-$HOME}"
LAUNCH_AGENTS_DIR="${HOST_HOME}/Library/LaunchAgents"
CLEAN_PATH_DEFAULT="${HOST_HOME}/.local/bin:${HOST_HOME}/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
CLEAN_PATH="${CDX_WRAPPER_LAUNCH_AGENT_PATH:-$CLEAN_PATH_DEFAULT}"

write_periodic_launch_agent_plist() {
  local label="$1"
  local log_file="$2"
  local interval_seconds="$3"
  shift 3
  local plist_path="$LAUNCH_AGENTS_DIR/${label}.plist"

  mkdir -p "$(dirname "$log_file")" "$LAUNCH_AGENTS_DIR"

  {
    printf '%s\n' '<?xml version="1.0" encoding="UTF-8"?>'
    printf '%s\n' '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">'
    printf '%s\n' '<plist version="1.0">'
    printf '%s\n' '<dict>'
    printf '%s\n' '  <key>Label</key>'
    printf '  <string>%s</string>\n' "$label"
    printf '%s\n' '  <key>ProgramArguments</key>'
    printf '%s\n' '  <array>'
    for arg in "$@"; do
      printf '    <string>%s</string>\n' "$arg"
    done
    printf '%s\n' '  </array>'
    printf '%s\n' '  <key>EnvironmentVariables</key>'
    printf '%s\n' '  <dict>'
    printf '    <key>HOME</key><string>%s</string>\n' "$HOST_HOME"
    printf '    <key>REAL_HOME</key><string>%s</string>\n' "$HOST_HOME"
    printf '    <key>PATH</key><string>%s</string>\n' "$CLEAN_PATH"
    printf '%s\n' '  </dict>'
    printf '%s\n' '  <key>RunAtLoad</key><true/>'
    printf '%s\n' '  <key>StartInterval</key>'
    printf '  <integer>%s</integer>\n' "$interval_seconds"
    printf '%s\n' '  <key>WorkingDirectory</key>'
    printf '  <string>%s</string>\n' "$HOST_HOME"
    printf '%s\n' '  <key>StandardOutPath</key>'
    printf '  <string>%s</string>\n' "$log_file"
    printf '%s\n' '  <key>StandardErrorPath</key>'
    printf '  <string>%s</string>\n' "$log_file"
    printf '%s\n' '</dict>'
    printf '%s\n' '</plist>'
  } >"$plist_path"

  printf '%s\n' "$plist_path"
}

restart_launch_agent() {
  local label="$1"
  local plist_path="$2"
  local domain="gui/$(id -u)"

  launchctl bootout "$domain" "$plist_path" >/dev/null 2>&1 || true
  launchctl bootstrap "$domain" "$plist_path"
  launchctl enable "$domain/$label" >/dev/null 2>&1 || true
  launchctl kickstart -k "$domain/$label" >/dev/null 2>&1 || true
}

remove_launch_agent() {
  local label="$1"
  local plist_path="$LAUNCH_AGENTS_DIR/${label}.plist"
  local domain="gui/$(id -u)"
  launchctl bootout "$domain" "$plist_path" >/dev/null 2>&1 || true
  rm -f "$plist_path"
}
