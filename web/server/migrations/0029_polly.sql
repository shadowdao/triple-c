-- Amazon Polly as a voice service. What is stored is a way to temporary AWS credentials, as
-- for a backend on Bedrock: a key, a key and a role, or a role that the service itself takes on.
ALTER TABLE voice_services ADD COLUMN role_arn text;
ALTER TABLE voice_services ALTER COLUMN sealed DROP NOT NULL;
ALTER TABLE voice_services DROP CONSTRAINT voice_services_kind_check;
ALTER TABLE voice_services ADD CONSTRAINT voice_services_kind_check
    CHECK (kind IN ('elevenlabs', 'polly'));
ALTER TABLE voice_services ADD CONSTRAINT voice_services_way CHECK (
    (sealed IS NOT NULL OR role_arn IS NOT NULL) AND (role_arn IS NULL OR kind = 'polly')
);
