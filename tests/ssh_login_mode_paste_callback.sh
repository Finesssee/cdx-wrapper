#!/usr/bin/env bash

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${REPO_ROOT}/target/debug/codex-account"

ROOT="$(mktemp -d)"
cleanup() {
  rm -rf "$ROOT"
}
trap cleanup EXIT

BASE_HOME="$ROOT/base-home"
mkdir -p "$BASE_HOME/.codex"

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
    "email": "ssh-mode@example.com",
    "name": "SSH Mode",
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
                        "account_id": "acct_ssh_mode",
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

export CODEX_BASE_HOME="$BASE_HOME"
export FAKE_CODEX_LOGIN_PORT="$PORT"
export CDX_PASTE_CALLBACK_PROMPT_DELAY_SECONDS="0"

output="$(
  printf 'http://localhost:%s/auth/callback?code=fake&state=ssh-mode\n' "$PORT" \
    | "$BIN" login --ssh 2>&1
)"

account="ssh-mode-at-example-dot-com"
auth_json="$BASE_HOME/.codex-accounts/$account/.codex/auth.json"

[[ -f "$auth_json" ]] || {
  printf 'expected auth file after pasted callback, got output:\n%s\n' "$output" >&2
  exit 1
}

printf '%s\n' "$output" | grep -q "SSH mode: finish browser auth on your local machine" || {
  printf 'expected ssh-mode prompt, got output:\n%s\n' "$output" >&2
  exit 1
}

printf '%s\n' "$output" | grep -q "Waiting for Codex to finish login and write auth..." || {
  printf 'expected wait-stage message, got output:\n%s\n' "$output" >&2
  exit 1
}

printf '%s\n' "$output" | grep -q "Identity: ssh-mode@example.com · plan plus" || {
  printf 'expected identity summary, got output:\n%s\n' "$output" >&2
  exit 1
}

printf 'ok\n'
