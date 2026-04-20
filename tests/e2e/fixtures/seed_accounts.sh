#!/usr/bin/env bash
# Sourceable helper that creates two fake accounts under a temp CODEX_BASE_HOME.
# After sourcing, the following are exported:
#   CODEX_BASE_HOME  – temp dir acting as the home
#   REAL_CODEX_BIN   – path to the stub_codex fixture
#   PATH             – prepended so cdx/cdxr/codex-account are found
#
# Prints the temp dir path to stdout for the caller.
set -euo pipefail

FIXTURE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$FIXTURE_DIR/../../.." && pwd)"

_SEED_TMP="$(mktemp -d)"

export CODEX_BASE_HOME="$_SEED_TMP"
export REAL_CODEX_BIN="$FIXTURE_DIR/stub_codex"

# Ensure repo binaries are on PATH (Rust release or bin/ wrappers).
if [ -d "$REPO_ROOT/target/release" ]; then
  export PATH="$REPO_ROOT/target/release:$PATH"
fi
export PATH="$REPO_ROOT/bin:$PATH"

# Create the shared .codex dir that cdx expects
mkdir -p "$CODEX_BASE_HOME/.codex"

ACCOUNTS_DIR="$CODEX_BASE_HOME/.codex-accounts"

# --- Account 1: recent login ---
ACCT1_KEY="alice--at-example-dot-com"
ACCT1_DIR="$ACCOUNTS_DIR/$ACCT1_KEY"
mkdir -p "$ACCT1_DIR/.codex"
cat > "$ACCT1_DIR/.codex/auth.json" <<'EOF'
{"auth_mode":"chatgpt","tokens":{"access_token":"tok-alice","refresh_token":"ref-alice"}}
EOF
cat > "$ACCT1_DIR/.codex-account.json" <<EOF
{
  "label": "Alice",
  "email": "alice@example.com",
  "identity_key": "alice-id",
  "lane_key": "plus",
  "auth_source": "native_login",
  "last_login_at": "$(date -u -d '2 minutes ago' '+%Y-%m-%dT%H:%M:%SZ' 2>/dev/null || date -u -v-2M '+%Y-%m-%dT%H:%M:%SZ')"
}
EOF

# --- Account 2: older login ---
ACCT2_KEY="bob--at-example-dot-com"
ACCT2_DIR="$ACCOUNTS_DIR/$ACCT2_KEY"
mkdir -p "$ACCT2_DIR/.codex"
cat > "$ACCT2_DIR/.codex/auth.json" <<'EOF'
{"auth_mode":"chatgpt","tokens":{"access_token":"tok-bob","refresh_token":"ref-bob"}}
EOF
cat > "$ACCT2_DIR/.codex-account.json" <<EOF
{
  "label": "Bob",
  "email": "bob@example.com",
  "identity_key": "bob-id",
  "lane_key": "plus",
  "auth_source": "native_login",
  "last_login_at": "$(date -u -d '2 hours ago' '+%Y-%m-%dT%H:%M:%SZ' 2>/dev/null || date -u -v-2H '+%Y-%m-%dT%H:%M:%SZ')"
}
EOF

printf '%s\n' "$_SEED_TMP"
