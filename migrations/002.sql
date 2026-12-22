-- Step 2 gap-closure schema: durable settings, aliases, published model
-- routing, channel telemetry, per-model cooldowns, media tasks and extended
-- request/metering fields. Existing metered_requests view intentionally keeps
-- its original column list for production compatibility.
CREATE TABLE IF NOT EXISTS settings (
    key text PRIMARY KEY,
    value jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS model_aliases (
    alias text PRIMARY KEY,
    target text NOT NULL
);
CREATE TABLE IF NOT EXISTS published_models (
    id text PRIMARY KEY,
    note text NOT NULL DEFAULT '',
    type text NOT NULL DEFAULT 'chat',
    strategy text NOT NULL DEFAULT 'priority',
    pricing jsonb NOT NULL DEFAULT '{}'::jsonb,
    channels jsonb NOT NULL DEFAULT '[]'::jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS channel_stats (
    model text NOT NULL,
    provider text NOT NULL,
    upstream text NOT NULL,
    ok bigint NOT NULL DEFAULT 0,
    fail bigint NOT NULL DEFAULT 0,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (model, provider, upstream)
);
CREATE TABLE IF NOT EXISTS model_cooldowns (
    account int NOT NULL REFERENCES accounts ON DELETE CASCADE,
    model text NOT NULL DEFAULT '',
    until timestamptz NOT NULL,
    PRIMARY KEY (account, model)
);
CREATE TABLE IF NOT EXISTS account_counters (
    account int NOT NULL REFERENCES accounts ON DELETE CASCADE,
    day date NOT NULL,
    kind text NOT NULL,
    model text NOT NULL DEFAULT '',
    count bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (account, day, kind, model)
);
CREATE TABLE IF NOT EXISTS checkins (
    id bigserial PRIMARY KEY,
    account int NOT NULL REFERENCES accounts ON DELETE CASCADE,
    created timestamptz NOT NULL DEFAULT now(),
    ok boolean NOT NULL DEFAULT false,
    already boolean NOT NULL DEFAULT false,
    info boolean NOT NULL DEFAULT false,
    message text NOT NULL DEFAULT '',
    credits bigint NOT NULL DEFAULT 0,
    raw jsonb NOT NULL DEFAULT '{}'::jsonb
);
CREATE INDEX IF NOT EXISTS checkins_account_created ON checkins(account, created DESC);
CREATE TABLE IF NOT EXISTS video_tasks (
    id text PRIMARY KEY,
    model text NOT NULL,
    provider int REFERENCES providers ON DELETE SET NULL,
    account int REFERENCES accounts ON DELETE SET NULL,
    upstream text NOT NULL DEFAULT '',
    prompt text NOT NULL DEFAULT '',
    status text NOT NULL DEFAULT 'running',
    video_url text NOT NULL DEFAULT '',
    cover_url text NOT NULL DEFAULT '',
    unwatermarked boolean NOT NULL DEFAULT false,
    error text NOT NULL DEFAULT '',
    handle jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS video_tasks_created ON video_tasks(created_at DESC);
ALTER TABLE accounts ADD COLUMN IF NOT EXISTS needs_relogin boolean NOT NULL DEFAULT false;
ALTER TABLE accounts ADD COLUMN IF NOT EXISTS last_used_at timestamptz;
ALTER TABLE accounts ADD COLUMN IF NOT EXISTS source text NOT NULL DEFAULT '';
ALTER TABLE requests ADD COLUMN IF NOT EXISTS protocol text NOT NULL DEFAULT '';
ALTER TABLE requests ADD COLUMN IF NOT EXISTS provider int;
ALTER TABLE requests ADD COLUMN IF NOT EXISTS reported_model text NOT NULL DEFAULT '';
ALTER TABLE requests ADD COLUMN IF NOT EXISTS finish text NOT NULL DEFAULT '';
ALTER TABLE requests ADD COLUMN IF NOT EXISTS client text NOT NULL DEFAULT '';
ALTER TABLE requests ADD COLUMN IF NOT EXISTS attempts jsonb NOT NULL DEFAULT '[]'::jsonb;
ALTER TABLE requests ADD COLUMN IF NOT EXISTS prompt_tokens bigint;
ALTER TABLE requests ADD COLUMN IF NOT EXISTS completion_tokens bigint;
ALTER TABLE requests ADD COLUMN IF NOT EXISTS cache_tokens bigint;
ALTER TABLE requests ADD COLUMN IF NOT EXISTS cost_cny double precision NOT NULL DEFAULT 0;
ALTER TABLE requests ADD COLUMN IF NOT EXISTS calls bigint NOT NULL DEFAULT 0;
ALTER TABLE requests ADD COLUMN IF NOT EXISTS unit text NOT NULL DEFAULT '';
CREATE INDEX IF NOT EXISTS requests_started ON requests(started DESC);
CREATE INDEX IF NOT EXISTS requests_model_started ON requests(model, started DESC);
CREATE INDEX IF NOT EXISTS account_counters_day ON account_counters(day);

ALTER TABLE accounts ADD COLUMN IF NOT EXISTS expires_at bigint NOT NULL DEFAULT 0;
