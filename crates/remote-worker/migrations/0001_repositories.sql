CREATE TABLE repositories (
    organization TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT,
    PRIMARY KEY (organization, name)
) STRICT;