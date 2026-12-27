-- When updates are installed. Of a user, of a group, or of everybody if both are null.
CREATE TABLE update_windows (
    id         uuid PRIMARY KEY,
    user_id    uuid UNIQUE REFERENCES users ON DELETE CASCADE,
    oidc_group text UNIQUE,
    -- People cannot choose their own.
    enforced   boolean NOT NULL DEFAULT false,
    at_start   boolean NOT NULL DEFAULT true,
    -- Monday is 1, Tuesday 2, Wednesday 4, and so on.
    days       integer NOT NULL CHECK (days BETWEEN 1 AND 127),
    starts     time NOT NULL,
    minutes    integer NOT NULL CHECK (minutes BETWEEN 60 AND 720),
    zone       text NOT NULL,
    CHECK (user_id IS NULL OR oidc_group IS NULL),
    CHECK (user_id IS NULL OR NOT enforced)
);
CREATE UNIQUE INDEX update_windows_everybody ON update_windows ((true))
    WHERE user_id IS NULL AND oidc_group IS NULL;
INSERT INTO update_windows (id, days, starts, minutes, zone)
    VALUES (gen_random_uuid(), 127, '03:00', 120, 'UTC');

-- What is known of a system's updates. No row: nobody has asked yet.
CREATE TABLE system_updates (
    system_id     uuid PRIMARY KEY REFERENCES systems ON DELETE CASCADE,
    -- As the system said it, after our check.
    facts         jsonb,
    checked_at    timestamptz,
    -- The last time that all was seen to be up to date, or was made so.
    updated_at    timestamptz,
    -- Look at it before anybody gets in: it was off since, or its disk is another one.
    off_since     timestamptz,
    put_off_since timestamptz,
    -- The start of the last window in which it was due and had no turn.
    no_turn_at    timestamptz,
    -- One of the words of `updates::Failure`.
    failure       text,
    failed_at     timestamptz,
    try_again_at  timestamptz,
    -- How many the last update has ended.
    terminals_ended integer
);

-- Since when no window is used on this platform, because systems did not come back.
ALTER TABLE platforms ADD COLUMN updates_stopped_at timestamptz,
    -- How many did not in a row.
    ADD COLUMN updates_lost integer NOT NULL DEFAULT 0;

-- Which template its OS disk is a copy of. Null for those from before.
ALTER TABLE machines ADD COLUMN template_vmid integer;

ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check
    CHECK (kind IN ('create', 'start', 'stop', 'rebuild', 'delete', 'setup',
                    'snapshot', 'restore', 'drop_snapshot', 'update'));
