-- Amazon Bedrock as a backend. What is stored are a region and a way to temporary AWS
-- credentials: a key, a key and a role, or a role that the service itself takes on.
ALTER TABLE backends ADD COLUMN region text, ADD COLUMN role_arn text;
ALTER TABLE backends DROP CONSTRAINT backends_kind_check;
ALTER TABLE backends ADD CONSTRAINT backends_kind_check
    CHECK (kind IN ('ollama_cloud', 'ollama', 'compatible', 'bedrock'));
ALTER TABLE backends ADD CONSTRAINT backends_bedrock CHECK (
    (kind = 'bedrock') = (region IS NOT NULL)
    AND (role_arn IS NULL OR kind = 'bedrock')
    -- Without a key the service uses its own identity, which is for no user's own backend.
    AND (kind <> 'bedrock' OR sealed IS NOT NULL OR (role_arn IS NOT NULL AND scope <> 'user'))
);

-- The backend for which a terminal may ask for AWS credentials. Null for one of the shared
-- memory. No foreign key: if the backend is gone, there is nothing to ask for.
ALTER TABLE terminal_credentials ADD COLUMN backend_id uuid;
-- One for the memory and one for each backend. As it was, a terminal could not have both.
ALTER TABLE terminal_credentials DROP CONSTRAINT terminal_credentials_one_each;
ALTER TABLE terminal_credentials ADD CONSTRAINT terminal_credentials_one_each
    UNIQUE NULLS NOT DISTINCT (system_id, terminal, backend_id);
