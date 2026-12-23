-- Snapshot trees and captured chunk payloads for hosted repositories
-- (ADR-0041, ADR-0050). Objects are content-addressed and scoped to the
-- fork network's shared history, so a fork reuses the same dim/region nodes
-- and blobs without copying rows, while unrelated histories stay isolated.
-- Root tree nodes and the commit's root hash FK live in 0006_commits.sql so
-- commits can anchor to them without an ALTER TABLE rebuild.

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
