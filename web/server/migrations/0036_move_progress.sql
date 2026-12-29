-- How far a copy from the desktop app is. What is to be done in the system is written here
-- before it is begun there, so that it goes on after the service or the system was away.
ALTER TABLE moves
    -- The most that comes, as the app announced it. NULL until the system has room for it.
    ADD COLUMN plan_files    bigint,
    ADD COLUMN plan_bytes    bigint,
    -- How many bundles are unpacked in the system, and how large they were packed.
    ADD COLUMN unpacked      integer NOT NULL DEFAULT 0,
    ADD COLUMN sent          bigint NOT NULL DEFAULT 0,
    -- The bundle after them, while it comes: how much of it is there from the beginning on.
    ADD COLUMN bundle_sha256 text CHECK (bundle_sha256 ~ '^[0-9a-f]{64}$'),
    ADD COLUMN bundle_size   bigint,
    ADD COLUMN received      bigint NOT NULL DEFAULT 0,
    -- What the system is to do, how often that was begun without an end, and when last.
    ADD COLUMN work          text CHECK (work IN ('unpack', 'place', 'take-back')),
    ADD COLUMN tries         integer NOT NULL DEFAULT 0,
    ADD COLUMN begun_at      timestamptz,
    -- By the clock of the system, exactly as it said it: the failure from before that.
    ADD COLUMN failed_at     double precision,
    -- When the system is asked next. NULL is now.
    ADD COLUMN look_at       timestamptz,
    -- From then on it can only be brought to its end.
    ADD COLUMN is_placing    boolean NOT NULL DEFAULT false,
    -- Whether there may be anything of it in the system that has to be removed.
    ADD COLUMN left_over     boolean NOT NULL DEFAULT false,
    ADD COLUMN failure       jsonb,
    -- Whether a failure is in the activity log: one of a move is enough.
    ADD COLUMN failure_noted boolean NOT NULL DEFAULT false,
    -- What became of it: numbers only.
    ADD COLUMN placed        jsonb,
    ADD COLUMN back          jsonb,
    ADD CONSTRAINT moves_plan CHECK ((plan_files IS NULL) = (plan_bytes IS NULL)),
    ADD CONSTRAINT moves_bundle CHECK ((bundle_sha256 IS NULL) = (bundle_size IS NULL)
        AND received BETWEEN 0 AND coalesce(bundle_size, 0));
CREATE INDEX moves_to_do ON moves (system_id) WHERE work IS NOT NULL OR left_over;
