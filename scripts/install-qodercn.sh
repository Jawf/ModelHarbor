#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
mkdir -p .tools
npm ci --prefix adapters/qodercn --ignore-scripts --no-fund --no-audit
ln -sf "$(command -v node)" .tools/qoder-node
