-- The label of whoever set the secret's value, kept as it was then.
ALTER TABLE secrets ADD COLUMN value_set_by text;
