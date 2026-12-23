#!/bin/sh
# Run as the database owner during deployment, never as the serving process.
set -eu
cd "$(dirname "$0")/.."
umask 077
case "${1:-}" in
  --test) database=modelharbor_canary_test; role=mh_test_runtime; file=.local/test-runtime-password ;;
  --production) database=modelharbor; role=mh_runtime; file=.local/runtime-password ;;
  *) echo 'Choose --test or --production' >&2; exit 2 ;;
esac
db() { docker compose exec -T db psql -X -q -v ON_ERROR_STOP=1 -U postgres "$@"; }
if [ "$database" = modelharbor_canary_test ]; then
  db -d postgres <<'SQL'
SELECT 'CREATE DATABASE modelharbor_canary_test' WHERE NOT EXISTS
  (SELECT FROM pg_database WHERE datname='modelharbor_canary_test')\gexec
SQL
fi
if [ ! -e "$file" ]; then
  if [ "$(db -d postgres -Atc "SELECT count(*) FROM pg_roles WHERE rolname='$role'")" != 0 ]; then
    echo "Restore missing runtime password before provisioning" >&2; exit 1
  fi
  openssl rand -hex 32 > "$file"
fi
chmod 600 "$file"
password=$(cat "$file")
case "$password" in *[!a-f0-9]*) exit 1;; esac
test "${#password}" = 64
test -s migrations/001.sql
test -s migrations/002.sql
{
  printf "\\%s\n" "set role $role" "set pw $password"
  cat <<'SQL'
BEGIN;
SET LOCAL lock_timeout = '5s';
DO $$ BEGIN
 IF NOT pg_try_advisory_xact_lock(3416,1) THEN
   RAISE EXCEPTION 'Stop the instance before migration';
 END IF;
END $$;
SELECT format('CREATE ROLE %I LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION PASSWORD %L', :'role', :'pw')
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname=:'role')\gexec
SQL
  cat migrations/001.sql
  cat migrations/002.sql
  cat <<'SQL'
GRANT USAGE ON SCHEMA public TO :"role";
GRANT SELECT ON providers,accounts,routes,apps,requests,audit,model_catalogs,inspections,metered_requests TO :"role";
GRANT INSERT ON providers,accounts,routes,apps,requests,audit,model_catalogs,inspections TO :"role";
GRANT UPDATE ON accounts,routes,apps,model_catalogs TO :"role";
GRANT DELETE ON routes TO :"role";
GRANT UPDATE(account,status,elapsed_ms,first_ms,tokens,detail,meter,provider,reported_model,finish,attempts,prompt_tokens,completion_tokens,cache_tokens,cost_cny,calls,unit) ON requests TO :"role";
GRANT DELETE ON model_catalogs TO :"role";
GRANT SELECT, INSERT, UPDATE, DELETE ON settings,model_aliases,published_models,channel_stats,model_cooldowns,account_counters,checkins,video_tasks TO :"role";
GRANT USAGE ON SEQUENCE providers_id_seq,accounts_id_seq,routes_id_seq,apps_id_seq,audit_id_seq,inspections_id_seq,checkins_id_seq TO :"role";
-- Account assignment happens after admission, before every upstream attempt.
SET LOCAL ROLE :"role";
UPDATE requests SET account = NULL WHERE false;
COMMIT;
SQL
} | db -d "$database"
