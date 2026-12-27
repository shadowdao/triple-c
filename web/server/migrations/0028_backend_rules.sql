-- Which backends people may use, and whether anything else signs Claude Code in. Without a
-- row nobody is limited.
CREATE TABLE backend_rules (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    -- For one user, for one group of the provider's, or for everybody if both are null.
    user_id      uuid REFERENCES users ON DELETE CASCADE,
    oidc_group   text,
    -- What admins call the group, if they gave it a name: some providers send IDs.
    name         text,
    own_backends boolean NOT NULL,
    own_keys     boolean NOT NULL,
    claude_login boolean NOT NULL,
    CONSTRAINT backend_rules_one_each UNIQUE NULLS NOT DISTINCT (user_id, oidc_group),
    CHECK (user_id IS NULL OR oidc_group IS NULL),
    CHECK (name IS NULL OR oidc_group IS NOT NULL)
);

-- The shared backends that a rule allows. One that is deleted leaves its rules, and an
-- empty list allows none.
CREATE TABLE backend_rule_backends (
    rule_id    uuid NOT NULL REFERENCES backend_rules ON DELETE CASCADE,
    backend_id uuid NOT NULL REFERENCES backends ON DELETE CASCADE,
    PRIMARY KEY (rule_id, backend_id)
);
CREATE INDEX backend_rule_backends_of_one ON backend_rule_backends (backend_id);
