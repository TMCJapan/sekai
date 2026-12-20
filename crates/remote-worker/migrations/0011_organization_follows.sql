-- Directed user -> organization follows and their aggregate metadata.
--
-- Only users follow organizations; organizations do not follow users or
-- other organizations. The composite primary key enforces one follow per
-- pair and serves the user's followed-organization listing and viewer state
-- (`organization_id` alone is indexed for an organization's follower list).
--
-- Counts extend the ADR-0055 metadata tables: user_metadata gains
-- following_organization_counts and organization_metadata gains
-- follower_counts, maintained by triggers in the same transaction as the
-- follow edge.

ALTER TABLE user_metadata
    ADD COLUMN following_organization_counts INTEGER NOT NULL DEFAULT 0
    CHECK (following_organization_counts >= 0);

ALTER TABLE organization_metadata
    ADD COLUMN follower_counts INTEGER NOT NULL DEFAULT 0
    CHECK (follower_counts >= 0);

CREATE TABLE organization_follows (
    user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    organization_id BLOB NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL DEFAULT (unixepoch() * 1000),
    PRIMARY KEY (user_id, organization_id)
) STRICT;

CREATE INDEX organization_follows_organization_id_idx
    ON organization_follows (organization_id);

CREATE TRIGGER organization_follows_counts_after_insert
AFTER INSERT ON organization_follows
BEGIN
    UPDATE user_metadata
    SET following_organization_counts = following_organization_counts + 1
    WHERE user_id = NEW.user_id;

    UPDATE organization_metadata
    SET follower_counts = follower_counts + 1
    WHERE organization_id = NEW.organization_id;
END;

CREATE TRIGGER organization_follows_counts_after_delete
AFTER DELETE ON organization_follows
BEGIN
    UPDATE user_metadata
    SET following_organization_counts = following_organization_counts - 1
    WHERE user_id = OLD.user_id AND following_organization_counts > 0;

    UPDATE organization_metadata
    SET follower_counts = follower_counts - 1
    WHERE organization_id = OLD.organization_id AND follower_counts > 0;
END;
