-- Tells this installation's guests from those of another on the same cluster.
-- One row, made here and never changed.
CREATE TABLE installation (
    id       uuid NOT NULL DEFAULT gen_random_uuid(),
    only_row boolean PRIMARY KEY DEFAULT true CHECK (only_row)
);
INSERT INTO installation DEFAULT VALUES;

-- A place where systems can run: one node of a Proxmox cluster.
CREATE TABLE platforms (
    id                     uuid PRIMARY KEY,
    name                   text NOT NULL UNIQUE,
    url                    text NOT NULL,
    -- The only certificates trusted for `url`; null for the usual ones.
    ca                     text,
    -- The API token, sealed.
    sealed                 bytea NOT NULL,
    node                   text NOT NULL,
    pool                   text NOT NULL,
    storage                text NOT NULL,
    bridge                 text NOT NULL,
    template_vmid          integer NOT NULL,
    vmid_first             integer NOT NULL,
    vmid_last              integer NOT NULL,
    network                jsonb NOT NULL,
    image                  text NOT NULL,
    -- Where the systems' connectors call; null for the service's public URL.
    connect_url            text,
    connect_ca             text,
    max_running_cores      integer NOT NULL,
    max_running_memory_mib integer NOT NULL,
    enabled                boolean NOT NULL,
    -- The last check of these settings, and what it found.
    checked_at             timestamptz,
    findings               jsonb NOT NULL DEFAULT '[]',
    -- Whether a system could reach the Proxmox API; null if none has tried.
    api_reachable          boolean,
    created_at             timestamptz NOT NULL DEFAULT now(),
    CHECK (vmid_first <= vmid_last)
);

CREATE TABLE sizes (
    id          uuid PRIMARY KEY,
    platform_id uuid NOT NULL REFERENCES platforms ON DELETE CASCADE,
    name        text NOT NULL,
    cores       integer NOT NULL CHECK (cores > 0),
    memory_mib  integer NOT NULL CHECK (memory_mib > 0),
    data_gib    integer NOT NULL CHECK (data_gib > 0),
    CONSTRAINT sizes_name_per_platform UNIQUE (platform_id, name)
);
