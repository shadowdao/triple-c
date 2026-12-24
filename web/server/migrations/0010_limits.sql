-- What each user may have at most, on all platforms together.
CREATE TABLE limits (
    -- Null for the default, which is for everybody without a row of their own.
    user_id        uuid REFERENCES users ON DELETE CASCADE,
    max_systems    integer NOT NULL CHECK (max_systems >= 0),
    -- Of running systems.
    max_cores      integer NOT NULL CHECK (max_cores >= 0),
    max_memory_mib integer NOT NULL CHECK (max_memory_mib >= 0),
    -- Of the data disks of all systems, stopped ones too.
    max_data_gib   integer NOT NULL CHECK (max_data_gib >= 0),
    -- The sizes that can be chosen; null for all. Those that are gone may still
    -- be named.
    sizes          uuid[],
    CONSTRAINT limits_user UNIQUE NULLS NOT DISTINCT (user_id)
);
INSERT INTO limits VALUES (NULL, 3, 8, 16384, 200, NULL);

-- For the data disks of all systems there together; null for no limit.
ALTER TABLE platforms ADD COLUMN max_data_gib integer CHECK (max_data_gib > 0);
