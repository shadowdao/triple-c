-- What a machine at AWS is known by before its instance is: the job whose launch may have made
-- one. Null if AWS was never asked for one, or has certainly made none, or if it has ended.
ALTER TABLE machines
    ADD COLUMN instance_type text,
    ADD COLUMN launch_job uuid UNIQUE;

-- As it was, but for systems on platforms that this service updates. The door of any other
-- would wait for an update that never comes, and nobody would get in.
CREATE OR REPLACE VIEW open_emergencies AS
    SELECT e.id AS emergency_id, s.id AS system_id, e.created_at, e.starts_at, x.let_in_at,
           CASE WHEN NOT (b.is_being_made OR m.restore_unfinished) THEN x.done_at END AS done_at,
           (x.done_at IS NULL OR m.restore_unfinished) AND x.let_in_at IS NULL AS is_to_do,
           b.is_being_made
    FROM emergencies e CROSS JOIN systems s
        JOIN machines m ON m.system_id = s.id JOIN users o ON o.id = s.owner_id
        JOIN platforms p ON p.id = m.platform_id AND p.kind = 'proxmox'
        LEFT JOIN emergency_systems x ON x.emergency_id = e.id AND x.system_id = s.id
        CROSS JOIN LATERAL (SELECT EXISTS (
            SELECT FROM jobs j WHERE j.system_id = s.id AND j.state = 'waiting'
                AND (j.kind IN ('create', 'rebuild') AND NOT j.for_good
                     OR j.kind = 'restore' AND NOT j.data ? 'went_back')) AS is_being_made) b
    WHERE e.ended_at IS NULL AND (e.for_all OR x.system_id IS NOT NULL) AND NOT o.blocked
        AND (b.is_being_made OR m.data_ready AND m.failure IS NULL);
