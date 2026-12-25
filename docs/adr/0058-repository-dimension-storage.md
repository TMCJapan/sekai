# ADR-0058: Per-dimension storage usage on the repository page

- Status: Accepted
- Date: 2026-12-25

## Context

The repository top page at `/:organization/:repository` shows the record,
description, and stars, but nothing about how much data the hosted backup
holds. A Minecraft world is naturally split by dimension, so showing the
stored chunk payload capacity per dimension tells visitors which parts of the
world take space.

The active snapshot root already maps dimension codes to dimension tree
nodes, and each dimension node maps region coordinates to region nodes whose
entries name chunk blobs. Computing the capacity from scratch on every page
view would read every region node and every blob row of the snapshot, which
is unbounded D1 work per request. Push already verifies and stores every new
tree node and blob, so it is the right place to record derived sizes.

## Decision

### Schema

`migrations/0013_dimension_sizes.sql` adds two derived tables keyed by the
history-scoped tree hash:

```sql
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
```

A region node's `bytes` is the sum of the stored payload lengths of the
distinct chunk blobs its entries name. A dimension node's `bytes` is the sum
of the region sizes its entries name; tree node and commit metadata bytes are
not counted. Payload bytes are the captured sector payloads already stored in
`blobs` (compressed as captured), not decompressed world sizes.

Push computes sizes for the new region and dimension nodes in the same D1
batch that inserts the objects, reusing cached rows for stored nodes an
incremental push did not upload. The size inserts count against the existing
push statement budget; legacy region sizes computed only to size a new
dimension node stay in memory and add no backfill rows to the batch. Deleting
a tree node or history cascades its size rows away. Snapshots written before
this migration are sized on read by walking their tree under a per-request
hash budget; the walk caches the computed region and dimension sizes so later
views use the cached path, and a snapshot beyond the budget omits the storage
list instead of turning the repository page into a storage error.

### API

`GET /v1/repos/:organization/:name` gains a `dimensions` field:

```json
{
  "organization": "my-org",
  "name": "my-project",
  "description": "My new repository",
  "starCount": 0,
  "starred": false,
  "dimensions": [
    { "dimension": "overworld", "bytes": 12345678 },
    { "dimension": "nether", "bytes": 2345678 }
  ]
}
```

The list describes the repository's active `refs/heads/main` snapshot in the
root tree's canonical dimension order. A repository without that ref answers
`"dimensions": []`. The label is the shared `Dimension` display form
(`overworld`, `nether`, `end`, or the raw namespace code for a custom
dimension, whose canonical name is not stored in the remote tree). Stored
size metadata missing or corrupt makes the detail answer
`500 storage_error`, like any other storage failure. Existing fields are
unchanged.

### Site

The repository page adds a Storage panel under About. It shows the total
payload bytes in the panel header and one row per dimension, formatted with
binary units and ordered largest first. A repository without snapshot data
shows the empty-state copy. Both locales carry the storage labels and known
dimension names.

## Consequences

- A repository page view stays cheap: one query resolves the active root
  node, and the cached dimension sizes add one row lookup per dimension
  instead of walking the whole snapshot.
- Sizes are derived state, so they can be recomputed from the object tables;
  they never decide commits or fetches. Historical totals, other branches,
  and cross-dimension blob deduplication are out of scope. Because payload
  sizes are summed per region node before summing dimensions, a blob shared
  by two regions is counted once per region.
- Push writes two extra size rows per new region and dimension node, and a
  push's existing statement budget also bounds them.
- A pre-migration snapshot whose tree exceeds the read fallback hash budget
  shows the empty storage state instead of failing the repository page; the
  legacy walk persists the size rows it computes under the budget.
- Custom dimensions appear as numeric codes on the page until the remote
  stores canonical dimension names.
- [ADR-0059](0059-repository-listing-capacity.md) extends `GET /v1/repos`
  summaries with the active snapshot's total capacity derived from these
  dimension sizes.
