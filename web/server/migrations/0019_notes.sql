-- What agents have learned, and people keep. A note belongs to a person or to a team.
CREATE TABLE notes (
    id           uuid PRIMARY KEY,
    user_id      uuid REFERENCES users ON DELETE CASCADE,
    team_id      uuid REFERENCES teams ON DELETE RESTRICT,
    -- A label, such as github.com/example/app, or folder:app. Never a permission.
    project      text,
    title        text NOT NULL,
    text         text NOT NULL,
    -- Raised by 1 whenever title or text change.
    version      integer NOT NULL DEFAULT 1,
    -- Who wrote this version: the user, or one of their agents.
    by_user      uuid REFERENCES users ON DELETE SET NULL,
    by_agent     boolean NOT NULL,
    -- Where that agent ran. The name is the system's at that time.
    terminal     uuid,
    system_name  text,
    -- Since when only this terminal has changed the note, for `note_versions`.
    agent_since  timestamptz,
    published_by uuid REFERENCES users ON DELETE SET NULL,
    -- An agent asks its person to publish it there.
    proposed_for uuid REFERENCES teams ON DELETE SET NULL,
    created_at   timestamptz NOT NULL,
    changed_at   timestamptz NOT NULL,
    deleted_at   timestamptz,
    -- Without ASCII's punctuation, which would make one word of a path or a name with
    -- dots, of which only the beginning can be found. `notes/search.rs` does the same.
    search       tsvector NOT NULL GENERATED ALWAYS AS (
        setweight(to_tsvector('simple'::regconfig,
            translate(title, '!"#$%&''()*+,-./:;<=>?@[\]^_`{|}~', repeat(' ', 32))), 'A')
        || setweight(to_tsvector('simple'::regconfig,
            translate(text, '!"#$%&''()*+,-./:;<=>?@[\]^_`{|}~', repeat(' ', 32))), 'D')
    ) STORED,
    CONSTRAINT notes_one_owner CHECK ((user_id IS NULL) <> (team_id IS NULL)),
    -- What a person's agents did where is not the team's to know.
    CONSTRAINT notes_origin_is_own CHECK (
        team_id IS NULL
        OR (terminal IS NULL AND system_name IS NULL AND agent_since IS NULL AND proposed_for IS NULL)
    ),
    CONSTRAINT notes_published_is_a_teams CHECK (user_id IS NULL OR published_by IS NULL),
    -- Two people's folders of one name need not be the same.
    CONSTRAINT notes_folder_is_own CHECK (user_id IS NOT NULL OR project NOT LIKE 'folder:%')
);
CREATE UNIQUE INDEX notes_title_per_project ON notes
    (user_id, team_id, project, lower(title)) NULLS NOT DISTINCT WHERE deleted_at IS NULL;
CREATE INDEX notes_team ON notes (team_id);
CREATE INDEX notes_user ON notes (user_id);
CREATE INDEX notes_by_user ON notes (by_user);
CREATE INDEX notes_published_by ON notes (published_by);
CREATE INDEX notes_proposed_for ON notes (proposed_for);
-- Without the list of entries that wait to be put in, which each search has to read as a
-- whole: that made searches some 200 ms slower while notes were written.
CREATE INDEX notes_search ON notes USING gin (search) WITH (fastupdate = off);

-- What a note said before.
CREATE TABLE note_versions (
    note_id     uuid NOT NULL REFERENCES notes ON DELETE CASCADE,
    version     integer NOT NULL,
    title       text NOT NULL,
    text        text NOT NULL,
    by_user     uuid REFERENCES users ON DELETE SET NULL,
    by_agent    boolean NOT NULL,
    terminal    uuid,
    system_name text,
    -- When it was written, and when something else took its place.
    changed_at  timestamptz NOT NULL,
    replaced_at timestamptz NOT NULL,
    PRIMARY KEY (note_id, version)
);
CREATE INDEX note_versions_by_user ON note_versions (by_user);
CREATE INDEX note_versions_replaced ON note_versions (replaced_at);

-- What the agent in a terminal proves itself with to reach the notes, and nothing
-- else.
CREATE TABLE terminal_credentials (
    -- SHA-256 of the credential, which itself is never stored.
    hash      bytea PRIMARY KEY,
    system_id uuid NOT NULL REFERENCES systems ON DELETE CASCADE,
    terminal  uuid NOT NULL,
    -- Whose the system was then.
    owner_id  uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    made_at   timestamptz NOT NULL,
    CONSTRAINT terminal_credentials_one_each UNIQUE (system_id, terminal)
);
CREATE INDEX terminal_credentials_owner ON terminal_credentials (owner_id);
