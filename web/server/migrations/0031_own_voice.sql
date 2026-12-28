-- Whether people may have things read by the voice of this installation's own server, if it has
-- one. It costs nothing and no text leaves for it, so everybody may at first.
ALTER TABLE voice_rules ADD COLUMN own_voice boolean NOT NULL DEFAULT true;
