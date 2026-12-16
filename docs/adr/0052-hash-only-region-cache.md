# ADR-0052: Store only the image content hash in the region cache

- Status: Accepted
- Date: 2026-12-16

## Context

ADR-0029 built the cache around the undecomposed `.mca` image: the default
sled tree held the raw bytes, and a side tree held the image's `hash_bytes`
digest. ADR-0031 then showed that the file-level change proof only needs
the digest - it re-reads the live file and compares `hash_bytes` of that
image. The stored bytes were never consulted outside tests.

Population (ADR-0030, ADR-0033) retained each image from the read through
its cache write so the bytes stored were exactly the bytes hashed. That
retention was useful only while the bytes were being persisted. Keeping it
after the digest-only proof means a whole-world commit writes a second copy
of the world into derived state nothing reads.

## Decision

- The cache keyspace maps a region node hash to the 32-byte `hash_bytes`
  digest of the undecomposed `.mca` image that produced it. The image bytes
  and the `mca_hashes` side tree are removed.
- `CacheStore::put(region, mca_hash)` drops the image argument;
  `fetch_image` is removed. `mca_hash(region)` remains the cheap side of
  the file-level change check.
- `put` uses a compare-and-swap from absent, which keeps the first entry
  wins idempotence without a cross-tree transaction. Any image digest that
  produced the region node is a valid representative, so a concurrent
  racer never errors.
- Population hashes each raw image and stores only its digest. The image
  drops after hashing instead of being retained through the cache write.
- The change proof is unchanged: a caller reads the cached digest, re-reads
  the live file, and compares digests.
- This supersedes ADR-0029's image storage and side-tree layout and
  ADR-0033's image-retention clause. The proof and population decisions in
  ADR-0031, ADR-0033, and ADR-0034 are otherwise unchanged.

## Consequences

- A whole-world commit no longer writes a second copy of the world into
  the cache; entries shrink to 32 bytes plus sled overhead.
- The cache can no longer hand back image bytes. In-repository callers
  already re-read the live file for the proof, so only the unused API and
  its tests disappear.
- The cache remains derived, rebuildable state: a torn write or a wipe
  costs performance only, and the first entry still wins for a region
  hash.
- Out of scope: cache eviction and any consumer that wants the original
  image rather than its digest.
