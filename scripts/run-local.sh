#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
umask 077
unset MH_TEST
if [ -z "${MH_HOST:-}" ] && [ -s .local/host ]; then
  MH_HOST=$(tr -d '\r\n' < .local/host)
fi
export MH_PROFILE=local
export MH_HOST="${MH_HOST:-127.0.0.1:3416}"
export MH_MAX_INFLIGHT="${MH_MAX_INFLIGHT:-512}"
test -x target/release/modelharbor || { echo "Build the gateway first: cargo build --release --locked" >&2; exit 1; }
test -s web/dist/index.html || { echo "Build the console first: (cd web && npm ci && npm run build)" >&2; exit 1; }
ulimit -n 8192
exec target/release/modelharbor
