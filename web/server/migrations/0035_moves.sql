-- Copies of a project from the desktop app into a system. An ended one stays for a while, for
-- its owner to see.
CREATE TABLE moves (
    id         uuid PRIMARY KEY,
    system_id  uuid NOT NULL REFERENCES systems ON DELETE CASCADE,
    -- Who asked for it, and whose the system was then.
    owner_id   uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    state      text NOT NULL CHECK (state IN ('waiting', 'open', 'finished', 'cancelled', 'ended')),
    -- SHA-256 of the code that starts it, until that is used, and then of the pass that the
    -- app got for it, until the end. Neither is ever stored itself.
    code_hash  bytea UNIQUE,
    pass_hash  bytea UNIQUE,
    created_at timestamptz NOT NULL,
    started_at timestamptz,
    used_at    timestamptz,
    ended_at   timestamptz,
    CONSTRAINT moves_code CHECK ((state = 'waiting') = (code_hash IS NOT NULL)),
    CONSTRAINT moves_pass CHECK ((state = 'open') = (pass_hash IS NOT NULL)),
    CONSTRAINT moves_started CHECK ((state = 'waiting') = (started_at IS NULL)
        AND (started_at IS NULL) = (used_at IS NULL)),
    CONSTRAINT moves_ended CHECK ((state IN ('waiting', 'open')) = (ended_at IS NULL))
);
CREATE INDEX moves_system ON moves (system_id);
CREATE INDEX moves_owner ON moves (owner_id);
CREATE UNIQUE INDEX moves_one_open ON moves (system_id) WHERE ended_at IS NULL;
