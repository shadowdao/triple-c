-- The ID of each backend that ever was. Whoever makes one may choose its ID, and
-- must not get that of one that is gone: systems keep it as their choice, and
-- would go on with another backend unseen.
CREATE TABLE backend_ids (
    id uuid PRIMARY KEY
);
INSERT INTO backend_ids
    SELECT id FROM backends
    UNION
    SELECT backend_id FROM systems WHERE backend_id IS NOT NULL;
