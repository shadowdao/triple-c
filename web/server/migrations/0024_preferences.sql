-- What a person has chosen for the pages themselves. Without a row all is as at first.
CREATE TABLE preferences (
    user_id     uuid PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    writing_box boolean NOT NULL DEFAULT false
);
