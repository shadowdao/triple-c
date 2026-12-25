-- What each member of a group of the provider's may have at most, instead of the
-- default in `limits`.
CREATE TABLE group_limits (
    -- As the provider writes it. Nobody has to be in it.
    oidc_group     text PRIMARY KEY,
    -- What admins call it, if they gave it a name: some providers send IDs.
    name           text,
    max_systems    integer NOT NULL CHECK (max_systems >= 0),
    max_cores      integer NOT NULL CHECK (max_cores >= 0),
    max_memory_mib integer NOT NULL CHECK (max_memory_mib >= 0),
    max_data_gib   integer NOT NULL CHECK (max_data_gib >= 0),
    -- As in `limits`: null for all, and some may be gone.
    sizes          uuid[]
);
