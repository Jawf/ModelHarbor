#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
umask 077
unset MH_TEST
export MH_PROFILE=local
export MH_MAX_INFLIGHT="${MH_MAX_INFLIGHT:-512}"
ulimit -n 8192
exec target/release/modelharbor
