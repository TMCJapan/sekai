-- Repository refs: the movable pointers a hosted repository advertises for
-- fetch (ADR-0019, ADR-0041). Refs stay per repository, so a fork copies them
-- while the shared history keeps commits and trees once (ADR-0050).
--
-- `name` is the full Git refname. The remote advertises branches and tags;
-- remote-tracking refs are a client-side view and never stored here.
--
-- Only born refs live here: a repository without a push has no rows, and the
-- write path only inserts names that resolve to a stored commit.
--
-- `history_id` repeats the repository's history so refs and commits share a
-- key space without a join. The composite foreign key below pins it to the
-- repository's own history, so a ref can never cross fork networks.
--
-- `commit_hash` is scoped to the same history and must name a stored commit.
-- The write path still verifies the object before inserting; reads join
-- commits on (history_id, commit_hash). Deleting a commit that a ref still
-- points at fails loudly instead of silently orphaning the ref.

-- SQLite only accepts a composite foreign key whose parent columns are
-- unique. `(id, history_id)` is trivially unique because `id` is the primary
-- key, but it still needs an index to serve as the parent key below.
CREATE UNIQUE INDEX repositories_id_history_idx ON repositories (id, history_id);

CREATE TABLE refs (
    repository_id BLOB NOT NULL,
    history_id BLOB NOT NULL,
    -- The CHECK pins the namespace and a non-empty short name; handlers
    -- validate the full RefName grammar with `sekai_util::RefName`.
    name TEXT NOT NULL COLLATE BINARY
        CHECK (name GLOB 'refs/heads/?*' OR name GLOB 'refs/tags/?*'),
    commit_hash BLOB NOT NULL CHECK (length(commit_hash) = 32),
    -- When the ref first appeared. Moving it preserves this stamp; it is
    -- informational and never part of the commit identity.
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (repository_id, name),
    -- The composite key proves the repository exists and ties the ref to the
    -- repository's own history; deleting the repository reclaims its refs.
    FOREIGN KEY (repository_id, history_id)
        REFERENCES repositories (id, history_id) ON DELETE CASCADE,
    -- A ref can only name a commit stored in its history. The parent side has
    -- no cascade, so deleting a live commit fails instead of dropping the ref.
    FOREIGN KEY (history_id, commit_hash)
        REFERENCES commits (history_id, commit_hash),
    -- Deleting a history (only reachable once its repositories are gone)
    -- reclaims any refs still scoped to it.
    FOREIGN KEY (history_id) REFERENCES histories (id) ON DELETE CASCADE
) STRICT;