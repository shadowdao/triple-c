CREATE TABLE jobs (
    id           uuid PRIMARY KEY,
    -- No foreign key: the job that removes a system must outlive it.
    system_id    uuid NOT NULL,
    -- The system's name, for the activity entry at the end.
    system_label text NOT NULL,
    kind         text NOT NULL CHECK (kind IN ('create', 'start', 'stop', 'rebuild', 'delete')),
    phase        text NOT NULL DEFAULT 'forward' CHECK (phase IN ('forward', 'back')),
    -- Empty until a worker begins the job.
    step         text NOT NULL DEFAULT '',
    step_since   timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- Never a secret: this is readable here and in every backup.
    data         jsonb NOT NULL,
    state        text NOT NULL DEFAULT 'waiting' CHECK (state IN ('waiting', 'done', 'failed')),
    error        text,
    -- Failed tries of this step in a row.
    tries        integer NOT NULL DEFAULT 0,
    not_before   timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- Who runs the job now, and for how long nobody else may.
    lease        uuid,
    lease_until  timestamptz,
    -- Another one with each step that is saved: tells whether a commit whose
    -- answer was lost took place.
    saved        uuid,
    -- Whether the job is past the point of no return.
    for_good     boolean NOT NULL DEFAULT false,
    actor_id     uuid,
    actor_label  text NOT NULL,
    address      text,
    created_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at  timestamptz,
    CONSTRAINT jobs_lease CHECK ((lease IS NULL) = (lease_until IS NULL)),
    CONSTRAINT jobs_finished CHECK (
        (state = 'waiting') = (finished_at IS NULL) AND (state = 'waiting' OR lease IS NULL)
    )
);
CREATE UNIQUE INDEX jobs_one_waiting ON jobs (system_id) WHERE state = 'waiting';
CREATE INDEX jobs_due ON jobs (not_before) WHERE state = 'waiting';
CREATE INDEX jobs_finished_at ON jobs (finished_at) WHERE finished_at IS NOT NULL;
CREATE INDEX jobs_of_system ON jobs (system_id, finished_at);
