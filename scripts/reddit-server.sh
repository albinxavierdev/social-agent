#!/usr/bin/env bash
# Start the API locally for hand-testing the Reddit endpoints. No database, no Docker, no keys.
#   ./scripts/reddit-server.sh        (Ctrl+C to stop)
# Then, in another terminal:  ./scripts/reddit.py GET '/reddit/posts?subreddit=rust&limit=3'
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
# shellcheck disable=SC1091
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
command -v cargo >/dev/null || { echo "Rust is not installed. Install it with: curl https://sh.rustup.rs -sSf | sh"; exit 1; }

PORT="${API_PORT:-8787}"
if curl -s "http://127.0.0.1:${PORT}/healthz" >/dev/null 2>&1; then
  echo "A server is already running on port ${PORT}. Just use ./scripts/reddit.py, or stop the other one first."
  exit 0
fi

echo "Building (first time takes a few minutes, later runs are fast)..."
cargo build --bin content-agent-api 2>&1 | grep -E "^(error|Finished)" || true

echo "Starting on http://127.0.0.1:${PORT}  — press Ctrl+C to stop."
export INTERNAL_AUTH_SECRETS="${DEV_SECRET:-dev-secret-dev-secret-dev-secret-1234}"
export BIND_ADDR="127.0.0.1:${PORT}" STORAGE_KIND=memory RUST_LOG="${RUST_LOG:-info}"
exec ./target/debug/content-agent-api
