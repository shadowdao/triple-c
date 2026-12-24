-- Which secrets its owner chose for a system. What is given to a terminal is
-- decided when it starts: see src/injection.rs.
CREATE TABLE system_secrets (
    system_id uuid NOT NULL REFERENCES systems (id) ON DELETE CASCADE,
    secret_id uuid NOT NULL REFERENCES secrets (id) ON DELETE CASCADE,
    PRIMARY KEY (system_id, secret_id)
);
CREATE INDEX system_secrets_secret ON system_secrets (secret_id);

-- Whether an admin set the value. Of the values there are already nobody knows
-- it for certain, so they count as set by somebody else.
ALTER TABLE secrets ADD COLUMN set_by_admin boolean NOT NULL DEFAULT false;

-- What a new machine begins with: src/machines/set_up.rs. No secrets.
ALTER TABLE systems
    ADD COLUMN repos jsonb NOT NULL DEFAULT '[]',
    ADD COLUMN setup_script text,
    -- What became of the last set-up terminal: `Last` in the same file.
    ADD COLUMN setup_last jsonb;

ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check
    CHECK (kind IN ('create', 'start', 'stop', 'rebuild', 'delete', 'setup'));
