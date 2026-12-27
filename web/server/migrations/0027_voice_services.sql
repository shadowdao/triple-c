-- Whoever turns text into sound for this installation: ElevenLabs, and later Amazon Polly.
-- A key is sealed for its row, kind and region. `told` is another one whenever people have
-- to be told anew where their text goes.
CREATE TABLE voice_services (
    id         uuid PRIMARY KEY,
    kind       text NOT NULL CHECK (kind IN ('elevenlabs')),
    name       text NOT NULL CONSTRAINT voice_services_name UNIQUE,
    region     text NOT NULL,
    model      text NOT NULL,
    no_logging boolean NOT NULL,
    sealed     bytea NOT NULL,
    version    integer NOT NULL DEFAULT 1,
    told       uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

-- Voices of these cost money and take text elsewhere, so nobody has them until an admin
-- allows it. `services` is null for all; some of its IDs may be gone. `speak_characters` is
-- for each person and month, and 0 for no limit.
ALTER TABLE voice_rules
    ADD COLUMN service_voices   boolean NOT NULL DEFAULT false,
    ADD COLUMN services         uuid[],
    ADD COLUMN speak_characters integer NOT NULL DEFAULT 100000 CHECK (speak_characters >= 0);

-- What everybody has had spoken in a month, by UTC. Only the current one is kept. What was
-- used counts also when the service is gone.
CREATE TABLE voice_use (
    user_id    uuid NOT NULL REFERENCES users ON DELETE CASCADE,
    month      date NOT NULL,
    service_id uuid NOT NULL,
    characters bigint NOT NULL,
    requests   bigint NOT NULL,
    PRIMARY KEY (user_id, month, service_id)
);

-- The `told` of those services that a person knows and wants.
ALTER TABLE preferences ADD COLUMN told uuid[] NOT NULL DEFAULT '{}';
