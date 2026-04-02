#!/usr/bin/env bash

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${REPO_ROOT}/target/debug/codex-account"

ROOT_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$ROOT_DIR"
}
trap cleanup EXIT

BASE_HOME="$ROOT_DIR/base-home"
ROOT="$BASE_HOME/.codex-accounts"

mkdir -p "$BASE_HOME/cli-proxy-plus/logs" "$ROOT"
FAKE_BIN="$ROOT_DIR/fake-bin"
mkdir -p "$FAKE_BIN"
PATH="$FAKE_BIN:$PATH"

cat >"$BASE_HOME/cli-proxy-plus/sync-cdx-codex-auths" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'sync %s\n' "$*" >> "$CDX_TEST_TRACKER_LOG"
EOF
chmod +x "$BASE_HOME/cli-proxy-plus/sync-cdx-codex-auths"

cat >"$BASE_HOME/cli-proxy-plus/codex-usage.py" <<'EOF'
#!/usr/bin/env python3
import os
from pathlib import Path
Path(os.environ["CDX_TEST_TRACKER_LOG"]).write_text(
    Path(os.environ["CDX_TEST_TRACKER_LOG"]).read_text() + "codex-usage\n"
)
EOF
chmod +x "$BASE_HOME/cli-proxy-plus/codex-usage.py"

cat >"$BASE_HOME/cli-proxy-plus/ai-usage.py" <<'EOF'
#!/usr/bin/env python3
import os
from pathlib import Path
Path(os.environ["CDX_TEST_TRACKER_LOG"]).write_text(
    Path(os.environ["CDX_TEST_TRACKER_LOG"]).read_text() + "ai-usage\n"
)
EOF
chmod +x "$BASE_HOME/cli-proxy-plus/ai-usage.py"

cat >"$FAKE_BIN/codex" <<'EOF'
#!/usr/bin/env bash

set -euo pipefail

if [[ "${1:-}" != "login" ]]; then
  printf 'unexpected args: %s\n' "$*" >&2
  exit 1
fi

python3 - "$HOME/.codex/auth.json" <<'PY'
import json
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
payload = {
    "auth_mode": "chatgpt",
    "tokens": {
        "access_token": "token",
        "refresh_token": "refresh",
        "account_id": "acct_swp2063",
    },
}
path.parent.mkdir(parents=True, exist_ok=True)
path.write_text(json.dumps(payload))
PY
EOF
chmod +x "$FAKE_BIN/codex"

TRACKER_LOG="$ROOT_DIR/tracker.log"
: > "$TRACKER_LOG"

account="swp2063"
home_dir="$ROOT/$account"
mkdir -p "$home_dir/.codex"

python3 - "$home_dir/.codex/auth.json" <<'PY'
import json
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
path.write_text(
    json.dumps(
        {
            "auth_mode": "chatgpt",
            "tokens": {
                "access_token": "token",
                "refresh_token": "refresh",
                "account_id": "acct_swp2063",
            },
        }
    )
)
PY

cat >"$home_dir/.codex-account.json" <<'EOF'
{
  "label": "swp2063",
  "email": "swp2063@example.com",
  "name": "SWP 2063"
}
EOF

export CODEX_BASE_HOME="$BASE_HOME"
export CDX_TEST_TRACKER_LOG="$TRACKER_LOG"

"$BIN" login "$account" >/dev/null 2>&1

grep -q "sync --account swp2063" "$TRACKER_LOG" || {
  printf 'expected sync invocation, got:\n%s\n' "$(cat "$TRACKER_LOG")" >&2
  exit 1
}

grep -q "codex-usage" "$TRACKER_LOG" || {
  printf 'expected codex-usage refresh, got:\n%s\n' "$(cat "$TRACKER_LOG")" >&2
  exit 1
}

grep -q "ai-usage" "$TRACKER_LOG" || {
  printf 'expected ai-usage refresh, got:\n%s\n' "$(cat "$TRACKER_LOG")" >&2
  exit 1
}

printf 'ok\n'
