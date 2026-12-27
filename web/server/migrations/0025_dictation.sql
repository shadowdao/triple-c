-- Who may dictate: one row for everybody, where `oidc_group` is null, and one for each
-- group that an admin has set something for. Nobody may until an admin allows it.
CREATE TABLE voice_rules (
    oidc_group text,
    dictation  boolean NOT NULL,
    UNIQUE NULLS NOT DISTINCT (oidc_group)
);
INSERT INTO voice_rules (oidc_group, dictation) VALUES (NULL, false);

-- What a person speaks, as Whisper calls it. Null for finding out each time.
ALTER TABLE preferences ADD COLUMN dictation_language text;
