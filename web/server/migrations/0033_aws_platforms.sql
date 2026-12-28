-- A platform is a node of Proxmox, as all were until now, or a part of an account at AWS.
-- What it is never changes. **The version before cannot run on this database any more.**
ALTER TABLE platforms
    ADD COLUMN kind text NOT NULL DEFAULT 'proxmox' CHECK (kind IN ('proxmox', 'aws')),
    ADD COLUMN region text,
    -- The 12 digits of whose account it is; null until a check has learnt it.
    ADD COLUMN account text,
    ADD COLUMN image_id text,
    ADD COLUMN subnets text[],
    ADD COLUMN security_group text,
    -- How many systems may run at a time. `max_running_cores` and the memory follow from it.
    ADD COLUMN max_systems integer CHECK (max_systems > 0),
    -- Whether only admins get systems there once it is open.
    ADD COLUMN admins_only boolean NOT NULL DEFAULT false,
    ALTER COLUMN url DROP NOT NULL,
    -- At AWS the access key; null there if the service signs in with its own role.
    ALTER COLUMN sealed DROP NOT NULL,
    ALTER COLUMN node DROP NOT NULL,
    ALTER COLUMN pool DROP NOT NULL,
    ALTER COLUMN storage DROP NOT NULL,
    ALTER COLUMN bridge DROP NOT NULL,
    ALTER COLUMN template_vmid DROP NOT NULL,
    ALTER COLUMN vmid_first DROP NOT NULL,
    ALTER COLUMN vmid_last DROP NOT NULL,
    ALTER COLUMN network DROP NOT NULL,
    ADD CONSTRAINT platforms_of_proxmox CHECK (kind <> 'proxmox' OR
        num_nulls(url, sealed, node, pool, storage, bridge, template_vmid, vmid_first, vmid_last,
                  network) = 0
        AND num_nonnulls(region, account, image_id, subnets, security_group, max_systems) = 0
        AND NOT admins_only),
    ADD CONSTRAINT platforms_of_aws CHECK (kind <> 'aws' OR
        num_nulls(region, image_id, subnets, security_group, max_systems) = 0
        AND cardinality(subnets) > 0
        AND num_nonnulls(url, ca, node, pool, storage, bridge, template_vmid, vmid_first,
                         vmid_last, network, connect_ca, api_reachable) = 0);

-- Such as `t3.large`: only at AWS, where cores and memory follow from it.
ALTER TABLE sizes ADD COLUMN instance_type text;

-- What a VMID is at Proxmox.
ALTER TABLE machines
    ADD COLUMN instance_id text,
    ADD CONSTRAINT machines_instance UNIQUE (platform_id, instance_id),
    ADD CONSTRAINT machines_one_id CHECK (num_nonnulls(vmid, instance_id) <= 1);
