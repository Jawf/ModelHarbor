#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/scripts" "$tmp/bin"
cp scripts/init-local.sh scripts/upstreams.default "$tmp/scripts/"
# Simulate a host without an existing volume. No database or network access.
printf '%s\n' '#!/bin/sh' 'test "$1" != volume' > "$tmp/bin/docker"
chmod +x "$tmp/bin/docker"
export PATH="$tmp/bin:$PATH"
cd "$tmp"
scripts/init-local.sh
cmp scripts/upstreams.default .local/upstreams
test "$(sort -u .local/upstreams | wc -l)" -eq 9
printf '%s\n' 'https://example.invalid/v1' > .local/upstreams
chmod 750 .local
chmod 640 .local/admin
scripts/init-local.sh
test "$(cat .local/upstreams)" = https://example.invalid/v1
test "$(find .local/admin -perm 0640)" = .local/admin
test "$(find .local -maxdepth 0 -perm 0750)" = .local
mv .local/upstreams saved
scripts/init-local.sh
test ! -e .local/upstreams
mv .local old
mkdir .local
cp saved .local/upstreams
scripts/init-local.sh
cmp saved .local/upstreams
echo 'PASS new install, preconfigured and restricted upstreams, missing file, runtime permissions'
