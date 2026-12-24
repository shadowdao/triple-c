-- OS disks that rebuilds have replaced or given up. Each is an unused volume of
-- the system's VM until the service has destroyed it, and is known by this exact
-- name: nothing else that is unused is ever destroyed or taken for one.
CREATE TABLE leftovers (
    system_id   uuid NOT NULL REFERENCES machines ON DELETE CASCADE,
    volume      text NOT NULL,
    since       timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- Why it is still there, if it was tried.
    error       text,
    tries       integer NOT NULL DEFAULT 0,
    not_before  timestamptz NOT NULL DEFAULT clock_timestamp(),
    -- Whether the VM may be without its protection because of this.
    is_open     boolean NOT NULL DEFAULT false,
    -- Who is at it, and until when. No job of the system is run meanwhile.
    lease       uuid,
    lease_until timestamptz,
    PRIMARY KEY (system_id, volume),
    CONSTRAINT leftovers_lease CHECK ((lease IS NULL) = (lease_until IS NULL))
);
