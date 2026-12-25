-- How Claude Code works in terminals: for everybody, one user or one system. A
-- team's would be one more scope with a column of its own.
CREATE TABLE settings (
    scope               text NOT NULL CHECK (scope IN ('everybody', 'user', 'system')),
    user_id             uuid REFERENCES users ON DELETE CASCADE,
    system_id           uuid REFERENCES systems ON DELETE CASCADE,
    -- Those that are set, by name.
    chosen              jsonb NOT NULL DEFAULT '{}',
    -- The names of those that nobody can change, and the most that a permission
    -- mode can allow.
    enforced            jsonb NOT NULL DEFAULT '[]',
    max_permission_mode text,
    version             integer NOT NULL DEFAULT 1,
    updated_at          timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT settings_scope_owner CHECK (
        (scope = 'user') = (user_id IS NOT NULL)
        AND (scope = 'system') = (system_id IS NOT NULL)
    ),
    CONSTRAINT settings_only_admins_enforce CHECK (
        scope = 'everybody' OR (enforced = '[]' AND max_permission_mode IS NULL)
    ),
    CONSTRAINT settings_one_per_owner UNIQUE NULLS NOT DISTINCT (scope, user_id, system_id)
);
CREATE INDEX settings_user ON settings (user_id);
CREATE INDEX settings_system ON settings (system_id);

-- Always there, so that two admins can wait for each other.
INSERT INTO settings (scope) VALUES ('everybody');
