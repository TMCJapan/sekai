-- Organization and repository registry. Every id is an immutable UUID stored
-- as a 16-byte BLOB; names are the wire-facing locators. Organization
-- membership lives in 0003_organization_members.sql, after users exist.

CREATE TABLE organizations (
    id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    name TEXT NOT NULL UNIQUE
) STRICT;

CREATE TABLE repositories (
    id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    organization BLOB NOT NULL REFERENCES organizations (id),
    name TEXT NOT NULL,
    description TEXT,
    UNIQUE (organization, name)
) STRICT;