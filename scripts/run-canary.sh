#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
umask 077
unset MH_TEST
export MH_PROFILE=production
export MH_MAX_INFLIGHT="${MH_MAX_INFLIGHT:-512}"
ulimit -n 8192
test -s web/dist/index.html
test -s .local/runtime-password
test -s .local/upstreams
exec target/release/modelharbor
