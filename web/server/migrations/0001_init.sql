CREATE TABLE users (
    id           uuid PRIMARY KEY,
    issuer       text NOT NULL,
    subject      text NOT NULL,
    email        text,
    display_name text,
    is_admin     boolean NOT NULL DEFAULT false,
    groups       text[] NOT NULL DEFAULT '{}',
    blocked      boolean NOT NULL DEFAULT false,
    last_sign_in timestamptz NOT NULL DEFAULT now(),
    created_at   timestamptz NOT NULL DEFAULT now(),
    UNIQUE (issuer, subject)
);

CREATE TABLE sessions (
    -- SHA-256 of the token; the token itself is never stored.
    token_hash   bytea PRIMARY KEY,
    user_id      uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    created_at   timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX sessions_user ON sessions (user_id);

CREATE TABLE teams (
    id            uuid PRIMARY KEY,
    name          text NOT NULL UNIQUE,
    oidc_group    text NOT NULL UNIQUE,
    manager_group text,
    created_at    timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE secrets (
    id         uuid PRIMARY KEY,
    scope      text NOT NULL CHECK (scope IN ('global', 'team', 'user')),
    team_id    uuid REFERENCES teams ON DELETE RESTRICT,
    user_id    uuid REFERENCES users ON DELETE CASCADE,
    kind       text NOT NULL CHECK (kind IN ('anthropic_api_key', 'bedrock', 'git', 'env')),
    name       text NOT NULL,
    meta       jsonb NOT NULL DEFAULT '{}',
    sealed     bytea NOT NULL,
    required   boolean NOT NULL DEFAULT false,
    version    integer NOT NULL DEFAULT 1,
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT secrets_scope_owner CHECK (
        (scope = 'team') = (team_id IS NOT NULL)
        AND (scope = 'user') = (user_id IS NOT NULL)
    ),
    -- NULLS NOT DISTINCT: global secrets have neither owner column set.
    CONSTRAINT secrets_name_per_owner UNIQUE NULLS NOT DISTINCT (scope, team_id, user_id, name)
);
CREATE INDEX secrets_team ON secrets (team_id);
CREATE INDEX secrets_user ON secrets (user_id);

-- No foreign keys: an entry outlives whoever and whatever it names.
CREATE TABLE activity (
    id           bigserial PRIMARY KEY,
    at           timestamptz NOT NULL DEFAULT now(),
    actor_id     uuid,
    actor_label  text NOT NULL,
    action       text NOT NULL,
    target_kind  text,
    target_id    uuid,
    target_label text,
    result       text NOT NULL CHECK (result IN ('ok', 'refused', 'failed')),
    detail       jsonb NOT NULL DEFAULT '{}'
);
CREATE INDEX activity_at ON activity (at);

CREATE TABLE key_check (
    id     integer PRIMARY KEY CHECK (id = 1),
    sealed bytea NOT NULL
);
