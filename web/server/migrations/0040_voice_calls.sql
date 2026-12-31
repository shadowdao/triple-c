-- Whether people may talk with Claude Code in its terminals. What they say goes through this
-- service, so nobody may until an admin allows it.
ALTER TABLE voice_rules ADD COLUMN calls boolean NOT NULL DEFAULT false;
