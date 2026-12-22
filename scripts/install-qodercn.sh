#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
command -v node >/dev/null || { echo "node is required" >&2; exit 1; }
command -v npm >/dev/null || { echo "npm is required" >&2; exit 1; }
umask 077
mkdir -p .tools
chmod 700 .tools
npm ci --prefix adapters/qodercn --ignore-scripts --no-fund --no-audit
ln -sf "$(command -v node)" .tools/qoder-node
