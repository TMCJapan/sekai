-- Dedicated aggregate metadata tables for users, organizations, and
-- repositories.
--
-- Readers need relation counts (followers, stars, organization members, ...)
-- without scanning every relation row: D1 bills rows read, so a COUNT(*) over
-- a relation grows linearly with its size. Each entity has one metadata row
-- with one column per count, maintained in the same transaction as every
-- relation change, including cascades.
--
--   user_metadata.follower_counts          accounts following the user
--   user_metadata.following_user_counts    accounts the user follows
--   user_metadata.organizations_counts     organizations the user belongs to
--   user_metadata.starred_counts           repositories the user starred
--   organization_metadata.member_counts    members of the organization
--   organization_metadata.repositories_counts  repositories it owns
--   repository_metadata.star_counts        accounts that starred the repository
--
-- A new relation such as organization follows extends the matching entity's
-- table with a column and adds insert/delete triggers with the same shape;
-- readers read the entity's metadata row instead of aggregating relations.

CREATE TABLE user_metadata (
    user_id BLOB NOT NULL PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    follower_counts INTEGER NOT NULL DEFAULT 0 CHECK (follower_counts >= 0),
    following_user_counts INTEGER NOT NULL DEFAULT 0 CHECK (following_user_counts >= 0),
    organizations_counts INTEGER NOT NULL DEFAULT 0 CHECK (organizations_counts >= 0),
    starred_counts INTEGER NOT NULL DEFAULT 0 CHECK (starred_counts >= 0)
) STRICT;

CREATE TABLE organization_metadata (
    organization_id BLOB NOT NULL PRIMARY KEY REFERENCES organizations (id) ON DELETE CASCADE,
    member_counts INTEGER NOT NULL DEFAULT 0 CHECK (member_counts >= 0),
    repositories_counts INTEGER NOT NULL DEFAULT 0 CHECK (repositories_counts >= 0)
) STRICT;

CREATE TABLE repository_metadata (
    repository_id BLOB NOT NULL PRIMARY KEY REFERENCES repositories (id) ON DELETE CASCADE,
    star_counts INTEGER NOT NULL DEFAULT 0 CHECK (star_counts >= 0)
) STRICT;

-- Backfill one metadata row per existing entity before installing triggers.
INSERT INTO user_metadata (
    user_id,
    follower_counts,
    following_user_counts,
    organizations_counts,
    starred_counts
)
SELECT u.id,
       (SELECT COUNT(*)
        FROM user_follows f
        WHERE f.followee_id = u.id),
       (SELECT COUNT(*)
        FROM user_follows f
        WHERE f.follower_id = u.id),
       (SELECT COUNT(*)
        FROM organization_members m
        WHERE m.user_id = u.id),
       (SELECT COUNT(*)
        FROM repository_stars s
        WHERE s.user_id = u.id)
FROM users u;

INSERT INTO organization_metadata (
    organization_id,
    member_counts,
    repositories_counts
)
SELECT o.id,
       (SELECT COUNT(*)
        FROM organization_members m
        WHERE m.organization_id = o.id),
       (SELECT COUNT(*)
        FROM repositories r
        WHERE r.organization = o.id)
FROM organizations o;

INSERT INTO repository_metadata (repository_id, star_counts)
SELECT r.id,
       (SELECT COUNT(*)
        FROM repository_stars s
        WHERE s.repository_id = r.id)
FROM repositories r;

-- Every new entity gets its zeroed metadata row; foreign keys cascade it
-- away when the entity is deleted.
CREATE TRIGGER users_create_metadata
AFTER INSERT ON users
BEGIN
    INSERT INTO user_metadata (user_id) VALUES (NEW.id);
END;

CREATE TRIGGER organizations_create_metadata
AFTER INSERT ON organizations
BEGIN
    INSERT INTO organization_metadata (organization_id) VALUES (NEW.id);
END;

CREATE TRIGGER repositories_create_metadata
AFTER INSERT ON repositories
BEGIN
    INSERT INTO repository_metadata (repository_id) VALUES (NEW.id);
END;

-- user_follows: both the followee's follower count and the follower's
-- following count move together.
CREATE TRIGGER user_follows_counts_after_insert
AFTER INSERT ON user_follows
BEGIN
    UPDATE user_metadata
    SET follower_counts = follower_counts + 1
    WHERE user_id = NEW.followee_id;

    UPDATE user_metadata
    SET following_user_counts = following_user_counts + 1
    WHERE user_id = NEW.follower_id;
END;

CREATE TRIGGER user_follows_counts_after_delete
AFTER DELETE ON user_follows
BEGIN
    UPDATE user_metadata
    SET follower_counts = follower_counts - 1
    WHERE user_id = OLD.followee_id AND follower_counts > 0;

    UPDATE user_metadata
    SET following_user_counts = following_user_counts - 1
    WHERE user_id = OLD.follower_id AND following_user_counts > 0;
END;

-- repository_stars: the repository's star count and the user's starred count.
CREATE TRIGGER repository_stars_counts_after_insert
AFTER INSERT ON repository_stars
BEGIN
    UPDATE repository_metadata
    SET star_counts = star_counts + 1
    WHERE repository_id = NEW.repository_id;

    UPDATE user_metadata
    SET starred_counts = starred_counts + 1
    WHERE user_id = NEW.user_id;
END;

CREATE TRIGGER repository_stars_counts_after_delete
AFTER DELETE ON repository_stars
BEGIN
    UPDATE repository_metadata
    SET star_counts = star_counts - 1
    WHERE repository_id = OLD.repository_id AND star_counts > 0;

    UPDATE user_metadata
    SET starred_counts = starred_counts - 1
    WHERE user_id = OLD.user_id AND starred_counts > 0;
END;

-- organization_members: the organization's member count and the user's
-- organization count.
CREATE TRIGGER organization_members_counts_after_insert
AFTER INSERT ON organization_members
BEGIN
    UPDATE organization_metadata
    SET member_counts = member_counts + 1
    WHERE organization_id = NEW.organization_id;

    UPDATE user_metadata
    SET organizations_counts = organizations_counts + 1
    WHERE user_id = NEW.user_id;
END;

CREATE TRIGGER organization_members_counts_after_delete
AFTER DELETE ON organization_members
BEGIN
    UPDATE organization_metadata
    SET member_counts = member_counts - 1
    WHERE organization_id = OLD.organization_id AND member_counts > 0;

    UPDATE user_metadata
    SET organizations_counts = organizations_counts - 1
    WHERE user_id = OLD.user_id AND organizations_counts > 0;
END;

-- repositories: the owning organization's repository count.
CREATE TRIGGER repositories_counts_after_insert
AFTER INSERT ON repositories
BEGIN
    UPDATE organization_metadata
    SET repositories_counts = repositories_counts + 1
    WHERE organization_id = NEW.organization;
END;

CREATE TRIGGER repositories_counts_after_delete
AFTER DELETE ON repositories
BEGIN
    UPDATE organization_metadata
    SET repositories_counts = repositories_counts - 1
    WHERE organization_id = OLD.organization AND repositories_counts > 0;
END;
