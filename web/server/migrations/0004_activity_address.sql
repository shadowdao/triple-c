-- Where the request came from. Unknown for entries made before this, and for
-- those the service makes by itself.
ALTER TABLE activity ADD COLUMN address text;
