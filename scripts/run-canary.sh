#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
umask 077
unset MH_TEST
export MH_PROFILE=production
export MH_HOST="${MH_HOST:-127.0.0.1:3416}"
export MH_MAX_INFLIGHT="${MH_MAX_INFLIGHT:-512}"
test -x target/release/modelharbor || { echo "Build the gateway first: cargo build --release --locked" >&2; exit 1; }
test -s web/dist/index.html
test -s .local/admin
test -s .local/encryption
test -s .local/runtime-password
test -s .local/upstreams
ulimit -n 8192
exec target/release/modelharbor
