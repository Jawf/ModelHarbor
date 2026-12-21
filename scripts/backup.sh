#!/bin/sh
# Restore verification always uses a fresh temporary database.
set -eu
cd "$(dirname "$0")/.."
umask 077
case "${1:-}" in
  --test) source_db=modelharbor_canary_test ;;
  --production) source_db=modelharbor ;;
  *) echo 'Choose --test or --production' >&2; exit 2 ;;
esac
db() { docker compose exec -T db "$@"; }
mkdir -p .local/backups
stamp=$(date -u +%Y%m%dT%H%M%SZ)
archive=".local/backups/$source_db-$stamp-$$.dump"
scratch="mh_restore_$(openssl rand -hex 8)"
test -n "$scratch"
db pg_dump -U postgres -Fc "$source_db" > "$archive.partial"
db pg_restore -l < "$archive.partial" >/dev/null
mv "$archive.partial" "$archive"
db createdb -U postgres -T template0 "$scratch"
trap 'db dropdb -U postgres "$scratch"' EXIT
db pg_restore -U postgres -d "$scratch" --single-transaction --no-owner --no-privileges < "$archive"
db psql -X -U postgres -d "$scratch" -v ON_ERROR_STOP=1 <<'SQL'
SELECT count(*) AS restored_requests FROM requests;
SELECT count(*) AS restored_accounts FROM accounts;
SELECT count(*) AS restored_events FROM audit;
DO $$ BEGIN
  IF to_regclass('public.metered_requests') IS NOT NULL THEN
    IF (SELECT count(*) FROM requests) <> (SELECT count(*) FROM metered_requests)
      THEN RAISE EXCEPTION 'metering mismatch'; END IF;
  END IF;
END $$;
SQL
echo "Restore verified: $archive"
