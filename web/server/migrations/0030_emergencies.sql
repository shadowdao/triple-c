-- Since when a system that was off waits to be looked at before anybody gets in: its first
-- connection after that. Null if nobody has to wait.
ALTER TABLE system_updates ADD COLUMN waits_since timestamptz;

-- The last failure after which nothing is installed by itself for some days. Others that come
-- later, as that nobody answered, change `failure`, and not this.
ALTER TABLE system_updates ADD COLUMN paused_by text, ADD COLUMN paused_at timestamptz;
UPDATE system_updates SET paused_by = failure, paused_at = failed_at
    WHERE failure IN ('dpkg', 'failed', 'workspace', 'no_restart', 'not_back');

-- Whoever has set a time so far was not told that a start would wait for updates too.
UPDATE update_windows SET at_start = false;
ALTER TABLE update_windows ALTER COLUMN at_start SET DEFAULT false;

-- What an admin has declared urgent: all updates, for everybody or for some systems.
CREATE TABLE emergencies (
    id          uuid PRIMARY KEY,
    -- For people to read.
    reason      text NOT NULL,
    for_all     boolean NOT NULL,
    created_by  uuid REFERENCES users ON DELETE SET NULL,
    -- What they were called then.
    created_label text NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- From then on nobody gets in before it is done.
    starts_at   timestamptz NOT NULL,
    ended_at    timestamptz
);

-- The systems that were named. If it is for all, those of which there is something to say.
CREATE TABLE emergency_systems (
    emergency_id uuid NOT NULL REFERENCES emergencies ON DELETE CASCADE,
    system_id    uuid NOT NULL REFERENCES systems ON DELETE CASCADE,
    done_at      timestamptz,
    -- An admin lets people in though it is not done.
    let_in_at    timestamptz,
    PRIMARY KEY (emergency_id, system_id)
);
CREATE INDEX emergency_systems_of_system ON emergency_systems (system_id);

-- Whom an emergency that goes on concerns, and what is so of it there. A system that is about
-- to have another disk is not done, whatever was so of the old one: `done_at` is null then.
-- Until it has the new one, nothing more is to do in the old one, and people may use that.
CREATE VIEW open_emergencies AS
    SELECT e.id AS emergency_id, s.id AS system_id, e.created_at, e.starts_at, x.let_in_at,
           CASE WHEN NOT (b.is_being_made OR m.restore_unfinished) THEN x.done_at END AS done_at,
           (x.done_at IS NULL OR m.restore_unfinished) AND x.let_in_at IS NULL AS is_to_do,
           b.is_being_made
    FROM emergencies e CROSS JOIN systems s
        JOIN machines m ON m.system_id = s.id JOIN users o ON o.id = s.owner_id
        LEFT JOIN emergency_systems x ON x.emergency_id = e.id AND x.system_id = s.id
        CROSS JOIN LATERAL (SELECT EXISTS (
            SELECT FROM jobs j WHERE j.system_id = s.id AND j.state = 'waiting'
                AND (j.kind IN ('create', 'rebuild') AND NOT j.for_good
                     OR j.kind = 'restore' AND NOT j.data ? 'went_back')) AS is_being_made) b
    WHERE e.ended_at IS NULL AND (e.for_all OR x.system_id IS NOT NULL) AND NOT o.blocked
        AND (b.is_being_made OR m.data_ready AND m.failure IS NULL);
