-- The label of whoever last changed the secret, kept as it was then.
ALTER TABLE secrets ADD COLUMN changed_by text;
