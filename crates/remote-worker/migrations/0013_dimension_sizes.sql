-- Cached per-node payload sizes for hosted snapshot trees.
--
-- The repository page shows how much captured chunk data each dimension of
-- the active snapshot holds. Walking every region node and blob on each page
-- view would scan the whole snapshot, so a push records the deduplicated
-- payload bytes of each region and dimension node it adds. A dimension size
-- is the sum of the region node sizes it references, and a region node size
-- is the sum of the distinct chunk payload sizes its entries name.
--
-- Sizes are derived state keyed by the content-addressed tree hash; the
-- history foreign key cascades them away with the nodes they describe.

CREATE TABLE region_tree_sizes (
    history_id BLOB NOT NULL,
    hash BLOB NOT NULL CHECK (length(hash) = 32),
    bytes INTEGER NOT NULL CHECK (bytes >= 0),
    PRIMARY KEY (history_id, hash),
    FOREIGN KEY (history_id, hash)
        REFERENCES region_tree (history_id, hash) ON DELETE CASCADE
) STRICT;

CREATE TABLE dim_tree_sizes (
    history_id BLOB NOT NULL,
    hash BLOB NOT NULL CHECK (length(hash) = 32),
    bytes INTEGER NOT NULL CHECK (bytes >= 0),
    PRIMARY KEY (history_id, hash),
    FOREIGN KEY (history_id, hash)
        REFERENCES dim_tree (history_id, hash) ON DELETE CASCADE
) STRICT;
