-- Points that a system can go back to. At Proxmox each is called `tcw` and its ID.
CREATE TABLE snapshots (
    id             uuid PRIMARY KEY,
    system_id      uuid NOT NULL REFERENCES systems ON DELETE CASCADE,
    -- What the owner calls it. For nobody else.
    label          text,
    -- `broken`: it was cut off, and can only be deleted.
    state          text NOT NULL DEFAULT 'taking' CHECK (state IN ('taking', 'ready', 'broken')),
    -- Proxmox has said so while nothing was at work on the VM, and does not any more once
    -- a deletion with `force` was asked for: saved right before that, it allows another
    -- one. Or the one call that took it is known to have failed, and Proxmox was cut off
    -- while it tidied up. Never of one that is complete.
    never_complete boolean NOT NULL DEFAULT false CHECK (NOT never_complete OR state <> 'ready'),
    created_at     timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX snapshots_system ON snapshots (system_id, created_at);

-- Of each system. 0 for none.
ALTER TABLE limits
    ADD COLUMN max_snapshots integer NOT NULL DEFAULT 2 CHECK (max_snapshots BETWEEN 0 AND 10);
ALTER TABLE group_limits
    ADD COLUMN max_snapshots integer NOT NULL DEFAULT 2 CHECK (max_snapshots BETWEEN 0 AND 10);

-- A way back was asked for, and it is not certain that both disks are of one moment. The
-- system is not started until it is.
ALTER TABLE machines ADD COLUMN restore_unfinished boolean NOT NULL DEFAULT false;
-- For an admin: {"name", "at"} of a lock that a snapshot has left at Proxmox, until a look
-- finds none.
ALTER TABLE machines ADD COLUMN seen_lock jsonb;

ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check
    CHECK (kind IN ('create', 'start', 'stop', 'rebuild', 'delete', 'setup',
                    'snapshot', 'restore', 'drop_snapshot'));
