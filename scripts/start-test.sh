#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
export MH_TEST=1
exec target/release/modelharbor
