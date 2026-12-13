-- Organization and repository registry. Every id is an immutable UUID stored
-- as a 16-byte BLOB; names are the wire-facing locators. Organization
-- membership lives in 0003_organization_members.sql, after users exist.
-- A repository is born into a history: the content-addressed namespace its
-- commits live in (0006_commits.sql). A fork shares its source's history, so
-- a fork network stores each commit once, not once per repository.

CREATE TABLE organizations (
    id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    name TEXT NOT NULL UNIQUE
) STRICT;

-- A shared commit-graph namespace (a fork network). Repositories reference
-- one; a fork points at the same history as its source. The id is an internal
-- UUID v7 like the repository's and never appears on the wire. Deleting a
-- history is blocked while any repository still references it.
CREATE TABLE histories (
    id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16)
) STRICT;

CREATE TABLE repositories (
    id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    organization BLOB NOT NULL REFERENCES organizations (id),
    history_id BLOB NOT NULL REFERENCES histories (id),
    name TEXT NOT NULL,
    description TEXT,
    UNIQUE (organization, name)
) STRICT;
