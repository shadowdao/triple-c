-- The VM behind a system. A system that somebody enrolled by hand has none.
CREATE TABLE machines (
    system_id   uuid PRIMARY KEY REFERENCES systems ON DELETE CASCADE,
    platform_id uuid NOT NULL REFERENCES platforms ON DELETE RESTRICT,
    -- Of the size it was created with, which may be gone by now.
    cores       integer NOT NULL CHECK (cores > 0),
    memory_mib  integer NOT NULL CHECK (memory_mib > 0),
    data_gib    integer NOT NULL CHECK (data_gib > 0),
    -- The workspace image.
    image       text NOT NULL,
    vmid        integer,
    -- Null if the network's DHCP server gives it one.
    address     text,
    -- What must be in `scsi0` and `scsi1` of the VM, saved as soon as it is
    -- known: nothing else of it is ever destroyed.
    os_volume   text,
    data_volume text,
    -- Whether the owner may have put something on the data disk. From then on
    -- it is never formatted, and going back never removes it.
    data_ready  boolean NOT NULL DEFAULT false,
    wanted      text NOT NULL CHECK (wanted IN ('running', 'stopped')),
    -- What Proxmox said last; null if it has not been asked.
    power       text CHECK (power IN ('running', 'stopped', 'missing')),
    power_since timestamptz,
    -- Why it cannot be used at all.
    failure     text,
    CONSTRAINT machines_vmid UNIQUE (platform_id, vmid),
    CONSTRAINT machines_address UNIQUE (platform_id, address)
);
