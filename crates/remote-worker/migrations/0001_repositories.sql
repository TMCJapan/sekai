CREATE TABLE repositories (
    id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    organization TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT,
    UNIQUE (organization, name)
) STRICT;
