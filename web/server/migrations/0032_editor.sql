-- An address is for a program that a person named, or for the editor that this service runs on
-- the system, at a port that nobody can name. Whoever had one there before loses the address.
DELETE FROM ports WHERE port = 27901;
ALTER TABLE ports ADD COLUMN kind text NOT NULL DEFAULT 'program'
    CHECK (kind IN ('program', 'editor'));
CREATE UNIQUE INDEX ports_one_editor ON ports (system_id) WHERE kind = 'editor';

-- Who may use the editor: one row for everybody, where `oidc_group` is null, and one for each
-- group that an admin has set something for. Everybody may at first where ports have
-- addresses, since those allow as much.
CREATE TABLE editor_rules (
    oidc_group text,
    allowed    boolean NOT NULL,
    UNIQUE NULLS NOT DISTINCT (oidc_group)
);
INSERT INTO editor_rules (oidc_group, allowed) VALUES (NULL, true);
