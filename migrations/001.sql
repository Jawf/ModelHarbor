CREATE TABLE IF NOT EXISTS providers (
 id serial PRIMARY KEY, name text UNIQUE NOT NULL, base text UNIQUE NOT NULL
);
CREATE TABLE IF NOT EXISTS accounts (
 id serial PRIMARY KEY, name text UNIQUE NOT NULL, provider int NOT NULL REFERENCES providers,
 secret bytea NOT NULL, capacity int NOT NULL CHECK(capacity BETWEEN 1 AND 256),
 enabled boolean NOT NULL DEFAULT true, cooldown timestamptz, reason text
);
CREATE TABLE IF NOT EXISTS routes (
 id serial PRIMARY KEY, alias text NOT NULL, provider int NOT NULL REFERENCES providers,
 upstream text NOT NULL, priority int NOT NULL CHECK(priority BETWEEN 1 AND 100),
 enabled boolean NOT NULL DEFAULT true, UNIQUE(alias,provider)
);
CREATE TABLE IF NOT EXISTS apps (
 id serial PRIMARY KEY, name text UNIQUE NOT NULL, digest text UNIQUE NOT NULL,
 alias text NOT NULL, enabled boolean NOT NULL DEFAULT true
);
CREATE TABLE IF NOT EXISTS requests (
 id text PRIMARY KEY, started timestamptz NOT NULL DEFAULT now(), app int NOT NULL REFERENCES apps,
 model text NOT NULL, account int REFERENCES accounts, streaming boolean NOT NULL,
 status int NOT NULL DEFAULT 0, elapsed_ms bigint, first_ms bigint, tokens bigint
);
CREATE INDEX IF NOT EXISTS recent ON requests(started DESC);
CREATE TABLE IF NOT EXISTS audit (
 id bigserial PRIMARY KEY, created timestamptz NOT NULL DEFAULT now(),
 action text NOT NULL, resource int NOT NULL
);

ALTER TABLE accounts ADD COLUMN IF NOT EXISTS upstream_id text;

CREATE TABLE IF NOT EXISTS model_catalogs (
 account int PRIMARY KEY REFERENCES accounts ON DELETE CASCADE,
 models jsonb NOT NULL DEFAULT '[]'::jsonb,
 updated_at timestamptz, next_refresh timestamptz NOT NULL DEFAULT now(),
 attempt text, busy_until timestamptz, failed boolean NOT NULL DEFAULT false
);

ALTER TABLE apps ADD COLUMN IF NOT EXISTS gateway_secret bytea;
CREATE UNIQUE INDEX IF NOT EXISTS one_gateway_key ON apps ((gateway_secret IS NOT NULL))
 WHERE gateway_secret IS NOT NULL;

ALTER TABLE requests ADD COLUMN IF NOT EXISTS detail text;
ALTER TABLE requests ADD COLUMN IF NOT EXISTS meter jsonb;
ALTER TABLE accounts ADD COLUMN IF NOT EXISTS quota jsonb;
ALTER TABLE accounts ADD COLUMN IF NOT EXISTS quota_at timestamptz;
ALTER TABLE accounts ADD COLUMN IF NOT EXISTS quota_due timestamptz;
ALTER TABLE accounts ADD COLUMN IF NOT EXISTS quota_failed boolean NOT NULL DEFAULT false;
CREATE TABLE IF NOT EXISTS inspections (
 id bigserial PRIMARY KEY, created timestamptz NOT NULL DEFAULT now(),
 account int REFERENCES accounts, task text NOT NULL, automatic boolean NOT NULL,
 outcome text NOT NULL
);
ALTER TABLE accounts ADD COLUMN IF NOT EXISTS login_name text;

-- Retain original request rows for reconciliation. Qoder CN can report a
-- zero/zero placeholder even on successful, credit-consuming completions.
CREATE OR REPLACE VIEW metered_requests AS
SELECT id,started,app,model,account,streaming,status,elapsed_ms,first_ms,detail,
       CASE WHEN placeholder THEN NULL ELSE tokens END AS tokens,
       CASE WHEN placeholder THEN meter - 'input' - 'output' - 'cached' ELSE meter END AS meter
FROM (
 SELECT r.*, (r.status=200 AND r.tokens=0 AND r.meter->>'input'='0'
   AND r.meter->>'output'='0' AND EXISTS (
      SELECT 1 FROM accounts a JOIN providers p ON p.id=a.provider
      WHERE a.id=r.account AND p.base='qodercn://cn')) AS placeholder
 FROM requests r
) report;
