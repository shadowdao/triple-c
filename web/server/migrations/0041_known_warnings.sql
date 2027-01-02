-- Warnings of a platform's check that an admin has acknowledged: they are shown as known, until
-- a check does not find them any more.
CREATE TABLE known_warnings (
    platform_id uuid NOT NULL REFERENCES platforms (id) ON DELETE CASCADE,
    -- The whole text, and the digest of what it is about if it does not name all: once it is about
    -- something else, it is a new warning.
    warning     text NOT NULL,
    -- Who it was, as in an activity entry.
    known_by    text NOT NULL,
    known_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (platform_id, warning)
);
