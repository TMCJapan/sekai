CREATE TABLE repositories (
    id BLOB NOT NULL PRIMARY KEY,
    organization TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT,
    UNIQUE (organization, name)
) STRICT;
