-- One star per account per repository, like GitHub's stargazers.
--
-- The composite primary key is the uniqueness rule itself, so concurrent
-- toggles cannot create duplicates. Both foreign keys cascade: deleting an
-- account or a repository reclaims the stars that point at it.

CREATE TABLE repository_stars (
    repository_id BLOB NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL DEFAULT (unixepoch() * 1000),
    PRIMARY KEY (repository_id, user_id)
) STRICT;

-- Counts by repository use the primary key; this index serves the reverse
-- lookup (every repository one account starred).
CREATE INDEX repository_stars_user_id_idx ON repository_stars (user_id);