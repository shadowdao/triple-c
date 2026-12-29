-- Keys that systems sign in with elsewhere: src/ssh_keys.rs. What of them is no secret, the
-- hosts too, is in "meta", as for the others.
ALTER TABLE secrets
    DROP CONSTRAINT secrets_kind_check,
    ADD CONSTRAINT secrets_kind_check
        CHECK (kind IN ('anthropic_api_key', 'bedrock', 'git', 'env', 'ssh_key'));
