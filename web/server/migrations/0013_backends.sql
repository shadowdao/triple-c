-- Where Claude Code gets its answers from, if not from Claude: Ollama Cloud, or
-- a server. For everybody, a team or one user, as secrets are.
CREATE TABLE backends (
    id          uuid PRIMARY KEY,
    scope       text NOT NULL CHECK (scope IN ('global', 'team', 'user')),
    team_id     uuid REFERENCES teams ON DELETE RESTRICT,
    user_id     uuid REFERENCES users ON DELETE CASCADE,
    kind        text NOT NULL CHECK (kind IN ('ollama_cloud', 'ollama', 'compatible')),
    name        text NOT NULL,
    address     text NOT NULL,
    model       text NOT NULL,
    small_model text,
    -- The key, which opens only together with this row's kind and address. Null
    -- if there is none.
    sealed      bytea,
    version     integer NOT NULL DEFAULT 1,
    updated_at  timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT backends_scope_owner CHECK (
        (scope = 'team') = (team_id IS NOT NULL)
        AND (scope = 'user') = (user_id IS NOT NULL)
    ),
    CONSTRAINT backends_cloud CHECK (
        kind <> 'ollama_cloud' OR (address = 'https://ollama.com' AND sealed IS NOT NULL)
    ),
    CONSTRAINT backends_name_per_owner UNIQUE NULLS NOT DISTINCT (scope, team_id, user_id, name)
);
CREATE INDEX backends_team ON backends (team_id);
CREATE INDEX backends_user ON backends (user_id);

-- Null for Claude. No foreign key: one that was removed stays the system's
-- choice, so that nothing takes its place without a word.
ALTER TABLE systems ADD COLUMN backend_id uuid;
