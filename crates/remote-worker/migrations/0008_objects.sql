-- Snapshot trees and captured chunk payloads for hosted repositories
-- (ADR-0041, ADR-0050). Objects are content-addressed and scoped to the
-- fork network's shared history, so a fork reuses the same root/dim/region
-- nodes and blobs without copying rows, while unrelated histories stay
-- isolated.
--
-- The commit's root hash anchors its snapshot tree. Existing rows default to
-- all-zero bytes until the push path can require it; the migration cannot
-- add a NOT NULL column without a constant default, and the schema is
-- pre-release. New writes always bind the real root hash.

ALTER TABLE commits ADD COLUMN root_hash BLOB NOT NULL
    DEFAULT X'0000000000000000000000000000000000000000000000000000000000000000'
    CHECK (length(root_hash) = 32);

CREATE TABLE root_tree (
    history_id BLOB NOT NULL REFERENCES histories (id) ON DELETE CASCADE,
    hash BLOB NOT NULL CHECK (length(hash) = 32),
    node BLOB NOT NULL,
    PRIMARY KEY (history_id, hash)
) STRICT;

CREATE TABLE dim_tree (
    history_id BLOB NOT NULL REFERENCES histories (id) ON DELETE CASCADE,
    hash BLOB NOT NULL CHECK (length(hash) = 32),
    node BLOB NOT NULL,
    PRIMARY KEY (history_id, hash)
) STRICT;

CREATE TABLE region_tree (
    history_id BLOB NOT NULL REFERENCES histories (id) ON DELETE CASCADE,
    hash BLOB NOT NULL CHECK (length(hash) = 32),
    node BLOB NOT NULL,
    PRIMARY KEY (history_id, hash)
) STRICT;

CREATE TABLE blobs (
    history_id BLOB NOT NULL REFERENCES histories (id) ON DELETE CASCADE,
    hash BLOB NOT NULL CHECK (length(hash) = 32),
    payload BLOB NOT NULL,
    PRIMARY KEY (history_id, hash)
) STRICT;
