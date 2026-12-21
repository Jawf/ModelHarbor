#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
umask 077
mkdir -p .local
chmod 700 .local
if [ -e .local/db.env ] || [ -e .local/admin ] || [ -e .local/encryption ] || docker volume inspect modelharbor_pgdata >/dev/null 2>&1; then
  for name in db.env admin encryption; do
    if [ ! -s ".local/$name" ]; then
      echo "Restore .local/$name before starting an existing installation" >&2
      exit 1
    fi
  done
else
  docker info >/dev/null
  openssl rand -hex 32 > .local/encryption
  openssl rand -hex 32 > .local/admin
  printf 'POSTGRES_PASSWORD=%s\nPOSTGRES_DB=modelharbor\n' "$(openssl rand -hex 32)" > .local/db.env
fi
chmod 600 .local/db.env .local/admin .local/encryption
docker compose up -d --wait
