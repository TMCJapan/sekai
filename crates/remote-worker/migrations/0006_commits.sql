-- Root snapshot-tree nodes, shared by the same history namespace as the
-- commits that name them. The stored bytes are the canonical entry array the
-- hash covers, so verification is one hash call. Deleting a history reclaims
-- its root nodes.

CREATE TABLE root_tree (
    history_id BLOB NOT NULL REFERENCES histories (id) ON DELETE CASCADE,
    hash BLOB NOT NULL CHECK (length(hash) = 32),
    node BLOB NOT NULL,
    PRIMARY KEY (history_id, hash)
) STRICT;

-- Content-addressed commits hosted in a history (a fork network's shared
-- object namespace). The primary key scopes the 32-byte commit hash to its
-- history, so every repository in the same network shares one set of commit
-- rows: a fork copies refs, not objects. Unrelated repositories live in
-- different histories, so a hash collision across networks can never
-- conflate their rows. `created_at_ms` keeps the commit's timestamp for
-- ordering. `root_hash` anchors the commit to a root tree in the same
-- history (ADR-0027). Deleting a history reclaims its commits; deleting one
-- repository leaves the shared history intact.

CREATE TABLE commits (
    history_id BLOB NOT NULL REFERENCES histories (id) ON DELETE CASCADE,
    commit_hash BLOB NOT NULL CHECK (length(commit_hash) = 32),
    created_at_ms INTEGER NOT NULL,
    root_hash BLOB NOT NULL CHECK (length(root_hash) = 32),
    PRIMARY KEY (history_id, commit_hash),
    FOREIGN KEY (history_id, root_hash)
        REFERENCES root_tree (history_id, hash)
) STRICT;

-- SQLite indexes the referenced side of a foreign key but never the child
-- side, so deleting a history's root_tree rows would scan commits once per
-- root without this index. It also serves lookups of a root's commits.
CREATE INDEX commits_root_hash_idx
    ON commits (history_id, root_hash);

-- Parent edges of the commit graph. A root commit has no row, an ordinary
-- commit one, a merge several. The composite primary key makes a parent
-- listed twice a single row, and reading in key order yields the canonical
-- parent order (parents are sorted before hashing). Both endpoints are scoped
-- to the same history and must name a stored commit, so an edge cannot cross
-- histories or dangle. Deleting a commit reclaims its outgoing edges; the
-- parent side has no cascade, so deleting a commit that children still point
-- at fails loudly instead of silently orphaning them.
CREATE TABLE commit_parents (
    history_id BLOB NOT NULL,
    commit_hash BLOB NOT NULL CHECK (length(commit_hash) = 32),
    parent_hash BLOB NOT NULL CHECK (length(parent_hash) = 32),
    PRIMARY KEY (history_id, commit_hash, parent_hash),
    FOREIGN KEY (history_id, commit_hash)
        REFERENCES commits (history_id, commit_hash) ON DELETE CASCADE,
    FOREIGN KEY (history_id, parent_hash)
        REFERENCES commits (history_id, commit_hash)
) STRICT;

-- SQLite indexes the referenced side of a foreign key but never the child
-- side, and (history_id, parent_hash) is not a prefix of the primary key.
-- This index serves the parent-side delete check and, with commit_hash
-- trailing the equality columns, answers "children of this commit" without
-- touching the table.
CREATE INDEX commit_parents_parent_idx
    ON commit_parents (history_id, parent_hash, commit_hash);
