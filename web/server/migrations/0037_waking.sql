-- The hardware (MAC) address of the computer that a backend runs on, by which it can be woken
-- if it sleeps. Only for a server that somebody has at an address of their own.
ALTER TABLE backends ADD COLUMN mac_address text;
ALTER TABLE backends ADD CONSTRAINT backends_mac_address CHECK (
    mac_address IS NULL
    OR (kind IN ('ollama', 'compatible') AND mac_address ~ '^[0-9a-f]{2}(:[0-9a-f]{2}){5}$')
);
