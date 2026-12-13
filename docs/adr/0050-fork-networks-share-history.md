# ADR-0050: Fork networks share a content-addressed history

- Status: Accepted
- Date: 2026-12-13

## Context

Hosted repositories should support GitHub-shaped forks: a fork is a new
repository with its own branches that continues the source's history,
not a byte-for-byte copy of every object. ADR-0041 decided that
"repositories never share objects: CAS dedup is per-repository" for the
self-hosted `sekai serve`, where each repository is a self-contained
directory. The D1 edge (ADR-0044) is a different substrate: rows are
cheap to share and copying a whole history per fork is exactly the waste
GitHub avoids.

The first hosted commit migration keyed `commits` by
`(repository_id, commit_hash)`, which forces a fork to duplicate every
commit row. Keying by `commit_hash` alone would share objects globally,
but conflates unrelated repositories if two of them ever name the same
hash. The collision fear is smaller than it looks: a commit ID is
`commit_hash(parents, created_at_ms, root)` (ADR-0027), and those three
inputs are exactly the columns the schema stores, so the server can
recompute the ID on push and reject a mismatch (the ADR-0041 object-stream
rule `hash_bytes(tag || payload) == hash`). A different payload under a
claimed hash is therefore refused at ingest, never stored. The real
design axis is the sharing boundary and deletion, not collision.

## Decision

### A history is the shared object namespace

`0001_repositories.sql` gains a `histories` table and a
`repositories.history_id` foreign key:

```sql
CREATE TABLE histories (
    id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16)
) STRICT;
```

A repository is born into one history; a fork points at the **same**
history as its source. The history id is an internal UUID v7 like the
repository id and never appears on the wire. `0006_commits.sql` scopes the
graph to the history instead of the repository:

```sql
CREATE TABLE commits (
    history_id BLOB NOT NULL REFERENCES histories (id) ON DELETE CASCADE,
    commit_hash BLOB NOT NULL CHECK (length(commit_hash) = 32),
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (history_id, commit_hash)
) STRICT;
```

`commit_parents` carries `history_id` in its primary key and in both
composite foreign keys, so an edge can neither cross histories nor dangle.
The child side cascades; the parent side does not, so deleting a commit
that children still point at fails loudly (the storage-local invariant).
Trees and blobs, when their migrations land, follow the same namespace:
content-addressed, verified on ingest, shared by every repository of the
network.

### Fork, push, and deletion

- **Fork** creates a repository whose `history_id` is the source's and
  copies its refs. No commit, tree, or blob row is copied. Refs stay
  per-repository (ADR-0019), which is what makes a fork an independent
  branch namespace rather than a mirror.
- **Push** verifies every object's hash before recording it, so a claimed
  hash that does not match its content is a 422, not a stored row. Within
  a network the objects are shared; across networks they are isolated by
  `history_id`, so even a hypothetical cross-repository collision cannot
  conflate two unrelated histories.
- **Deleting a repository** reclaims its stars and refs but leaves the
  shared history intact for the rest of the network. **Deleting a
  history** is blocked while any repository references it; once the last
  one leaves, it cascades to its commits and edges.
- Repository creation mints a fresh history in the same batch as the
  repository. The history insert is conditional on the address not
  existing, so an idempotent re-create neither orphans a history nor
  re-identifies the stored one.

## Consequences

- Forks are zero-copy and unrelated repositories stay isolated, matching
  GitHub's fork-network object sharing without a global keyspace.
- Supersedes ADR-0041's "repositories never share objects" **for the D1
  edge only**; the self-hosted file-backed `sekai serve` keeps per-repository
  CAS dedup. ADR-0044's `repositories` row gains `history_id`.
- Serving must be reachability-gated: a repository may only serve commits
  its own refs reach, so a public source never exposes a private fork's
  objects that happen to share the network's pool. This binds the read and
  sync handlers when they land (ADR-0041).
- Out of scope, as follow-ups: the `refs` table and fork endpoint,
  `forked_from` lineage metadata, cross-network push (copies the needed
  objects into the target history), detaching a fork into its own history,
  and reclaiming orphan objects. The schema is pre-release: databases that
  applied an older migration are recreated, not upgraded in place.
