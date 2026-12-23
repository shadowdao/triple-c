-- Sign-ins on their way through the provider. Each is good for one callback.
CREATE TABLE sign_in_attempts (
    -- SHA-256 of the state parameter, which itself is never stored.
    state_hash    bytea PRIMARY KEY,
    nonce         text NOT NULL,
    pkce_verifier text NOT NULL,
    return_to     text NOT NULL,
    -- SHA-256 of the cookie of the browser that started it.
    browser_hash  bytea NOT NULL,
    created_at    timestamptz NOT NULL
);
CREATE INDEX sign_in_attempts_created_at ON sign_in_attempts (created_at);
