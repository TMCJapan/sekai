-- One directed follow edge per account pair: follower_id follows followee_id.
--
-- The composite primary key is the uniqueness rule itself, so concurrent or
-- repeated follows cannot create duplicates. Both foreign keys cascade when
-- either account is deleted. Self-follows are rejected by the CHECK as well
-- as by the API.

CREATE TABLE user_follows (
    follower_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    followee_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL DEFAULT (unixepoch() * 1000),
    PRIMARY KEY (follower_id, followee_id),
    CHECK (follower_id <> followee_id)
) STRICT;

-- Follower counts and listings for a followed account use this index; the
-- primary key serves the following direction.
CREATE INDEX user_follows_followee_id_idx ON user_follows (followee_id);
