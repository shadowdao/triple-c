-- Whether whoever may use a variable is shown its value on the page, too. It is
-- sealed like the others all the same.
ALTER TABLE secrets
    ADD COLUMN visible boolean NOT NULL DEFAULT false,
    -- Whether every system of its owner has it, also those that come later. No rows in
    -- system_secrets, so nothing has to be done for a new system.
    ADD COLUMN on_all_systems boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT secrets_only_variables_visible CHECK (kind = 'env' OR NOT visible),
    ADD CONSTRAINT secrets_only_own_on_all CHECK (scope = 'user' OR NOT on_all_systems);
