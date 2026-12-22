#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
unset MH_HOST
export MH_PROFILE=local
export MH_TEST=1
test -x target/release/modelharbor || { echo "Build the gateway first: cargo build --release --locked" >&2; exit 1; }
exec target/release/modelharbor
