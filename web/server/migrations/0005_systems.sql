CREATE TABLE systems (
    id         uuid PRIMARY KEY,
    owner_id   uuid NOT NULL REFERENCES users ON DELETE RESTRICT,
    name       text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT systems_name_per_owner UNIQUE (owner_id, name)
);

-- What a system's connector proves itself with.
CREATE TABLE credentials (
    id           uuid PRIMARY KEY,
    system_id    uuid NOT NULL REFERENCES systems ON DELETE CASCADE,
    -- SHA-256 of the credential, which itself is never stored.
    hash         bytea NOT NULL UNIQUE,
    state        text NOT NULL CHECK (state IN ('pending', 'active', 'revoked')),
    created_at   timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz
);
CREATE INDEX credentials_system ON credentials (system_id);
CREATE UNIQUE INDEX credentials_one_active ON credentials (system_id) WHERE state = 'active';

CREATE TABLE enrolments (
    -- SHA-256 of the token, which itself is never stored.
    token_hash    bytea PRIMARY KEY,
    system_id     uuid NOT NULL REFERENCES systems ON DELETE CASCADE,
    expires_at    timestamptz NOT NULL,
    -- What the token was spent on. Not SET NULL: that would make a spent token
    -- good again.
    credential_id uuid REFERENCES credentials ON DELETE CASCADE
);
CREATE INDEX enrolments_system ON enrolments (system_id);
CREATE INDEX enrolments_credential ON enrolments (credential_id);
