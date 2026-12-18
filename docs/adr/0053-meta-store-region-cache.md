# ADR-0053: Fold the region-image cache into the metadata store

- Status: Accepted
- Date: 2026-12-17

## Context

ADR-0052 shrank the region-image cache to one 32-byte image content hash per
region node, but kept it in a separate sled keyspace (`cache/`) with its own
adapter, trait, session lock, and store layout marker. The payload is tiny
and purely derived, while the metadata database already owns the
`region_tree` hashes the cache keys against. Keeping a second embedded
database only for that mapping adds open/close cost, another lock, and a
second format surface without a durability requirement that SQLite cannot
meet.

## Decision

- Remove the `CacheStore` trait and the `SekaiStore::Cache` associated
  type/accessors; `Store` composes metadata and blobs only. Move the cache
  operations onto `MetaStore`: `put_mca_hash`/`put_mca_hashes`, `mca_hash`,
  and `clear_mca_hashes`. Image digests use a typed `McaHash` alongside
  `RegionHash` so the cache key and value cannot be swapped positionally.
  The cache stays an adapter-neutral boundary, so remote or in-memory
  backends can implement the same methods.
- Add a `region_cache(region_hash BLOB PRIMARY KEY, mca_hash BLOB NOT NULL)`
  table to `crates/storage-local/schema/sqlite.sql`. Multi-row `INSERT ...
  ON CONFLICT DO NOTHING` preserves first-entry-wins idempotence; reads and
  clears are ordinary SQLite statements. The cache is still derived,
  rebuildable state: it is stored beside the history tables but is never
  read to decide a commit or checkout, and wiping it costs performance only.
- Remove the local `SledCache` adapter, the `<root>/cache` keyspace and its
  layout marker. `put_mca_hashes` commits one update pass in a single
  transaction (statements batched under SQLite's bind limit), so the pass
  pays one durable commit instead of one fsync per region file, and
  `update_cache` drops the shared world lock before that write. Cache writes
  no longer have an advisory `sync`, and no crash-order barrier is needed
  for derived rows.
- `update_cache` writes cache rows through `meta_mut()`, and `clean_cache`
  clears them through the same metadata handle. Bump `STORE_VERSION` from
  8 to 9: pre-release policy recreates stores instead of migrating, so an
  old store with a `cache/` keyspace fails the version gate loudly.

## Consequences

- The local store has two components (`meta.sqlite` and `blobs/`) instead
  of three, and the cache shares the metadata connection and version gate.
- The cache schema remains in `meta.sqlite`, but the single-source-of-truth
  invariant is unchanged: only history tables and CAS blobs are
  authoritative, and the `region_cache` table can be deleted at any time.
- This supersedes ADR-0029's third keyspace/adapter layout, ADR-0052's
  cache-keyspace wording, and the cache-adapter clauses of the architecture
  docs; the proof, population, and hash-only decisions from ADR-0029,
  ADR-0031, ADR-0033, ADR-0034, and ADR-0052 remain in force.
