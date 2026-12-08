-- Which user belongs to which organization. Defined after 0002_auth.sql so
-- the user foreign key can reference the accounts table.

CREATE TABLE organization_members (
    organization_id BLOB NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    PRIMARY KEY (organization_id, user_id)
) STRICT;

CREATE INDEX organization_members_user_id_idx ON organization_members (user_id);