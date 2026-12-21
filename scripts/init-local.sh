#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
umask 077
mkdir -p .local
chmod 700 .local
if [ ! -e .local/db.env ]; then
  printf 'POSTGRES_PASSWORD=%s\nPOSTGRES_DB=modelharbor\n' "$(openssl rand -hex 32)" > .local/db.env
fi
for name in admin encryption; do
  test -s .local/$name || openssl rand -hex 32 > .local/$name
done
chmod 600 .local/db.env .local/admin .local/encryption
docker compose up -d --wait
