-- What listens on a port of a system and has an address of its own.
CREATE TABLE ports (
    id         uuid PRIMARY KEY,
    -- The first label of the address: random, and never used again.
    name       text NOT NULL UNIQUE CHECK (name ~ '^[a-z2-7]{26}$'),
    system_id  uuid NOT NULL REFERENCES systems ON DELETE CASCADE,
    -- Whose the system was then. With another owner this row counts for nothing.
    owner_id   uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    port       integer NOT NULL CHECK (port BETWEEN 1 AND 65535),
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT ports_once UNIQUE (system_id, port)
);
CREATE INDEX ports_owner ON ports (owner_id);

-- What the service gave to a browser to be let in with, once and within a minute.
CREATE TABLE port_codes (
    -- SHA-256, as of all that is secret here.
    code_hash    bytea PRIMARY KEY,
    port_id      uuid NOT NULL REFERENCES ports ON DELETE CASCADE,
    session_hash bytea NOT NULL REFERENCES sessions ON DELETE CASCADE,
    -- Of the cookie of the browser that asked.
    asked_hash   bytea NOT NULL,
    -- Names of cookies that no program gets.
    held_back    text[] NOT NULL,
    created_at   timestamptz NOT NULL
);
CREATE INDEX port_codes_port ON port_codes (port_id);
CREATE INDEX port_codes_session ON port_codes (session_hash);

-- The browsers that were let in. They are out once the session ends.
CREATE TABLE port_sessions (
    token_hash   bytea PRIMARY KEY,
    port_id      uuid NOT NULL REFERENCES ports ON DELETE CASCADE,
    session_hash bytea NOT NULL REFERENCES sessions ON DELETE CASCADE,
    held_back    text[] NOT NULL,
    created_at   timestamptz NOT NULL
);
CREATE INDEX port_sessions_port ON port_sessions (port_id, session_hash, created_at);
CREATE INDEX port_sessions_session ON port_sessions (session_hash);
