-- Who may have answers and announcements read aloud. Everybody may at first: voices of a
-- person's own device cost nothing, and nothing leaves the installation.
ALTER TABLE voice_rules ADD COLUMN reading boolean NOT NULL DEFAULT true;

-- What a person has chosen for that: a voice and which states are said. Null for all of
-- them, with the browser's own choice of a voice. And the one device that says them, by
-- an ID that its browser made up.
ALTER TABLE preferences
    ADD COLUMN speak     jsonb,
    ADD COLUMN speaks_on uuid;
