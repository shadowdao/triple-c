-- The browsers that are told when an agent needs somebody. A row ends with the
-- session that it was last seen with, if that is ended and not only over.
CREATE TABLE devices (
    id            uuid PRIMARY KEY,
    user_id       uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    -- As in "sessions". No foreign key: a session that nobody used for some hours
    -- is gone, and its browser is to be told all the same.
    session_hash  bytea NOT NULL,
    -- SHA-256 of the address at the push service. The address itself and the keys
    -- are sealed: whoever has them can have the browser show something.
    endpoint_hash bytea NOT NULL UNIQUE,
    sealed        bytea NOT NULL,
    name          text NOT NULL,
    needs_you     boolean NOT NULL,
    ended         boolean NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    visited_at    timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX devices_user ON devices (user_id);
CREATE INDEX devices_session ON devices (session_hash);

-- What push services know this installation by. A browser gives its address for
-- this key alone, so it stays the same.
CREATE TABLE push_key (
    id     integer PRIMARY KEY CHECK (id = 1),
    sealed bytea NOT NULL
);
