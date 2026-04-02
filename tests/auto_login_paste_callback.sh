#!/usr/bin/env bash

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# Load function definitions without triggering the CLI dispatch at the end.
# shellcheck source=/dev/null
source <(awk '/^cmd="\$\{1:-\}"/ { exit } { print }' "$REPO_ROOT/bin/codex-account")

ROOT="$(mktemp -d)"
BASE_HOME="$ROOT/base-home"
GLOBAL_CODEX_DIR="$BASE_HOME/.codex"
GLOBAL_CONFIG_FILE="$GLOBAL_CODEX_DIR/config.toml"
GLOBAL_AGENTS_FILE="$GLOBAL_CODEX_DIR/AGENTS.md"
GLOBAL_MODELS_CACHE_FILE="$GLOBAL_CODEX_DIR/models_cache.json"
GLOBAL_VERSION_FILE="$GLOBAL_CODEX_DIR/version.json"
GLOBAL_PERSONALITY_MIGRATION_FILE="$GLOBAL_CODEX_DIR/.personality_migration"
GLOBAL_HISTORY_FILE="$GLOBAL_CODEX_DIR/history.jsonl"
GLOBAL_SESSION_INDEX_FILE="$GLOBAL_CODEX_DIR/session_index.jsonl"
GLOBAL_STATE_SQLITE_FILE="$GLOBAL_CODEX_DIR/state_5.sqlite"
GLOBAL_SKILLS_DIR="$GLOBAL_CODEX_DIR/skills"
GLOBAL_MEMORIES_DIR="$GLOBAL_CODEX_DIR/memories"
GLOBAL_RULES_DIR="$GLOBAL_CODEX_DIR/rules"
GLOBAL_VENDOR_IMPORTS_DIR="$GLOBAL_CODEX_DIR/vendor_imports"
GLOBAL_CACHE_DIR="$GLOBAL_CODEX_DIR/cache"
GLOBAL_LOG_DIR="$GLOBAL_CODEX_DIR/log"
GLOBAL_SESSIONS_DIR="$GLOBAL_CODEX_DIR/sessions"
GLOBAL_SHELL_SNAPSHOTS_DIR="$GLOBAL_CODEX_DIR/shell_snapshots"
GLOBAL_SQLITE_DIR="$GLOBAL_CODEX_DIR/sqlite"
GLOBAL_TMP_DIR="$GLOBAL_CODEX_DIR/tmp"
ACTIVE_ACCOUNT_FILE="$ROOT/.active_account"
TOUCHED_ACCOUNT_FILE="$ROOT/.touched_account"
SESSION_PINS_FILE="$ROOT/.session-account-pins.json"
LAST_ACCOUNT_FILE="$ACTIVE_ACCOUNT_FILE"
LEGACY_LAST_ACCOUNT_FILE="$ROOT/.last_account"
POST_RUN_DIR="$ROOT/.post-run"
POST_RUN_QUEUE_DIR="$POST_RUN_DIR/queue"
POST_RUN_LOCK_DIR="$POST_RUN_DIR/worker.lock"

cleanup() {
  rm -rf "$ROOT"
}
trap cleanup EXIT

mkdir -p "$BASE_HOME" "$GLOBAL_CODEX_DIR"

FAKE_BIN="$ROOT/fake-bin"
mkdir -p "$FAKE_BIN"
PATH="$FAKE_BIN:$PATH"

PORT="$(python3 - <<'PY'
import socket

sock = socket.socket()
sock.bind(("127.0.0.1", 0))
print(sock.getsockname()[1])
sock.close()
PY
)"

cat >"$FAKE_BIN/codex" <<'EOF'
#!/usr/bin/env bash

set -euo pipefail

if [[ "${1:-}" != "login" ]]; then
  printf 'unexpected args: %s\n' "$*" >&2
  exit 1
fi

port="${FAKE_CODEX_LOGIN_PORT:?missing port}"

python3 - "$HOME" "$port" <<'PY'
import base64
import json
import pathlib
import socket
import sys
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

home_dir = pathlib.Path(sys.argv[1])
port = int(sys.argv[2])
auth_path = home_dir / ".codex" / "auth.json"
done = {"ok": False}

payload = {
    "email": "ssh-user@example.com",
    "name": "SSH User",
    "https://api.openai.com/auth": {
        "chatgpt_plan_type": "plus",
    },
}
payload_bytes = json.dumps(payload, separators=(",", ":")).encode()
payload_b64 = base64.urlsafe_b64encode(payload_bytes).decode().rstrip("=")
id_token = f"eyJhbGciOiJub25lIn0.{payload_b64}.signature"


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        return

    def do_GET(self):
        if not self.path.startswith("/auth/callback?"):
            self.send_response(404)
            self.end_headers()
            return

        auth_path.parent.mkdir(parents=True, exist_ok=True)
        auth_path.write_text(
            json.dumps(
                {
                    "auth_mode": "chatgpt",
                    "tokens": {
                        "id_token": id_token,
                        "access_token": "access-token",
                        "refresh_token": "refresh-token",
                        "account_id": "acct_ssh_user",
                    },
                }
            )
        )
        done["ok"] = True
        self.send_response(302)
        self.send_header("Location", "https://example.com/done")
        self.end_headers()


httpd = HTTPServer(("127.0.0.1", port), Handler)
httpd.socket.settimeout(0.5)

print(f"Starting local login server on http://localhost:{port}.", flush=True)
print("If your browser did not open, navigate to this URL to authenticate:", flush=True)
print("", flush=True)
print(
    f"https://auth.openai.com/oauth/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A{port}%2Fauth%2Fcallback",
    flush=True,
)
print("", flush=True)
print("On a remote or headless machine? Use `codex login --device-auth` instead.", flush=True)

deadline = time.time() + 5
while time.time() < deadline and not done["ok"]:
    try:
        httpd.handle_request()
    except socket.timeout:
        pass

raise SystemExit(0 if done["ok"] else 1)
PY
EOF
chmod +x "$FAKE_BIN/codex"

export FAKE_CODEX_LOGIN_PORT="$PORT"
export CDX_PASTE_CALLBACK_PROMPT_DELAY_SECONDS="0"

output="$(
  printf 'http://localhost:%s/auth/callback?code=fake&state=ssh\n' "$PORT" \
    | auto_login "" 2>&1
)"

account="ssh-user-at-example-dot-com"
auth_json="$ROOT/$account/.codex/auth.json"
metadata_json="$ROOT/$account/.codex-account.json"

[[ -f "$auth_json" ]] || {
  printf 'expected auth file after pasted callback, got output:\n%s\n' "$output" >&2
  exit 1
}

[[ -f "$metadata_json" ]] || {
  printf 'expected metadata file after pasted callback\n' >&2
  exit 1
}

active="$(tr -d '\n' < "$ACTIVE_ACCOUNT_FILE")"
touched="$(tr -d '\n' < "$TOUCHED_ACCOUNT_FILE")"

[[ "$active" == "$account" ]] || {
  printf 'expected active account %s, got %s\n' "$account" "$active" >&2
  exit 1
}

[[ "$touched" == "$account" ]] || {
  printf 'expected touched account %s, got %s\n' "$account" "$touched" >&2
  exit 1
}

find "$ROOT" -mindepth 1 -maxdepth 1 -type d -name '.pending.*' | grep -q . && {
  printf 'expected pending account dirs to be promoted away\n' >&2
  exit 1
}

printf '%s\n' "$output" | grep -q "Saved account as: $account" || {
  printf 'expected saved-account message, got output:\n%s\n' "$output" >&2
  exit 1
}

printf '%s\n' "$output" | grep -q "Waiting for Codex to finish login and write auth..." || {
  printf 'expected wait-stage message, got output:\n%s\n' "$output" >&2
  exit 1
}

printf '%s\n' "$output" | grep -q "Identity: ssh-user@example.com · plan plus" || {
  printf 'expected identity summary, got output:\n%s\n' "$output" >&2
  exit 1
}

printf 'ok\n'
