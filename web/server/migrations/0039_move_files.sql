-- The files of a project come with a copy too: its format 2. And of a bundle, one piece may come
-- before the one in front of it, so that two can be on their way at once.
ALTER TABLE moves
    -- How the app writes its bundles. It also says where in the system their pieces wait.
    ADD COLUMN format       integer NOT NULL DEFAULT 1,
    -- The most bytes that one bundle has, packed, as the app announced it. NULL in format 1.
    ADD COLUMN plan_largest bigint,
    -- The piece that is there already, but not what is in front of it: from where to where it
    -- goes in the bundle.
    ADD COLUMN ahead_from   bigint,
    ADD COLUMN ahead_to     bigint,
    -- The most that the system had done of it whenever something was begun there.
    ADD COLUMN steps        bigint,
    -- The same whenever it was looked at, for people to see.
    ADD COLUMN steps_seen   bigint,
    -- How often something was begun there since somebody asked for it.
    ADD COLUMN starts       integer NOT NULL DEFAULT 0,
    ADD CONSTRAINT moves_ahead CHECK ((ahead_from IS NULL) = (ahead_to IS NULL)
        AND (ahead_from IS NULL OR bundle_size IS NOT NULL
             AND ahead_from > received AND ahead_to > ahead_from AND ahead_to <= bundle_size));
