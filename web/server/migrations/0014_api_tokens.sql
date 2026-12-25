-- What programs manage the service with.
CREATE TABLE api_tokens (
    id             uuid PRIMARY KEY,
    -- SHA-256 of the token; the token itself is never stored.
    token_hash     bytea NOT NULL UNIQUE,
    name           text NOT NULL,
    -- What it may do: [{"area": "teams", "change": true}].
    areas          jsonb NOT NULL,
    -- It works only while this user is an admin and not blocked.
    made_by        uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    created_at     timestamptz NOT NULL,
    ends_at        timestamptz NOT NULL,
    last_used_at   timestamptz,
    last_used_from text
);
CREATE INDEX api_tokens_made_by ON api_tokens (made_by);

-- An actor that is a token, and who had made it. Null for people and for the
-- service itself.
ALTER TABLE activity
    ADD COLUMN actor_kind        text CHECK (actor_kind = 'token'),
    ADD COLUMN token_maker_id    uuid,
    ADD COLUMN token_maker_label text;

-- Whether a blocked user was an admin then: no token may unblock one. Of those who
-- are blocked already nobody knows, since a sign-in that is refused takes it away.
ALTER TABLE users ADD COLUMN blocked_admin boolean NOT NULL DEFAULT false;
UPDATE users SET blocked_admin = blocked;
