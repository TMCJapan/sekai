# ADR-0051: Fused whole-world commit and cache population

- Status: Accepted
- Date: 2026-12-14

## Context

ADR-0034 split `sekai commit` into two sequential app operations:
`update_cache` (read and normalize every file, populate the region-image
cache) then `commit` (read and normalize the in-scope files again, store
blobs, record history). The split gave one population path and one
soundness argument, but it pays for every whole-world commit twice: two
reads, two decompressions, two NBT normalizations of every chunk. On a
13 GiB world the duplicate normalization alone is minutes of CPU, and the
first commit - where nothing is yet cached or stored - has no proof pass
to skip it.

Two further costs dominated the first commit's wall time:

- Blob writes were one `CAS put` per chunk, each a blocking-pool hop,
  awaited sequentially on the caller's executor. Millions of chunks meant
  millions of serialized round trips.
- Every file's cache population ran after its turn in the ingest rather
  than feeding from the same read; with the standalone update pass, the
  whole world was traversed twice.

## Decision

Add `WorldHandleMut::commit_with_cache`, a single pass that reads and
hashes each file once and feeds both ends:

- **One ingest, two sinks.** Each in-scope file is read and normalized
  once; its chunk payloads reach the CAS and its image content hash keys its
  cache entry under the region node its own chunks produce (the ADR-0033
  soundness argument, unchanged).
- **Batched blob writes, overlapped ingest.** `BlobStore::put_batch` stores a
  whole file's payloads in one backend call (one blocking-pool hop, then a
  tight insert loop whose returned old value gives exact novelty), instead of
  a hop per chunk. Ingest fans files out through `ThreadRunner::run`: worker
  threads read and hash files at the runner's bounded parallelism while the
  caller's executor drains completions and issues one batched `put_batch` per
  file, so hashing other files overlaps the store writes without spawning
  per-file threads.
- **Batched, hash-only cache rows.** The fused ingest collects only each
  file's 32-byte image content hash, keyed under the region node its chunks
  produce; the proof (ADR-0031) re-reads the live file and compares digests,
  so image bytes are never stored or consulted (ADR-0052). The collected
  rows are written through `MetaStore::put_mca_hashes` in one metadata
  transaction before the blob sync, keeping first-entry-wins semantics
  (ADR-0053).
- **Faster inflate.** The zlib chunk path uses `zlib-rs` (pure Rust, `no_std`
  via the rust allocator, runtime SIMD dispatch) instead of `miniz_oxide`,
  roughly halving decompression time; `miniz_oxide` stays for the gzip path.
  `ChunkHasher` reuses one inflate state and output buffer across a file's
  chunks.
- **Whole-world scope only.** A partial scope records only in-scope chunks,
  so it cannot key a fully covered file's cache node; `commit_with_cache`
  falls back to the ADR-0034 two-pass composition there. The standalone
  `update_cache` and history-only `commit` operations are unchanged.
- **Output contract.** `total_ms` is the fused run's wall time
  (`CommitTimings.total`); `cache_ms` is the cache-put subset of it, not a
  separate pass added on top. Field names and shapes are unchanged.

`sekai commit` calls `commit_with_cache` (unless `--no-cache`, which calls
history-only `commit`).

## Consequences

- A whole-world commit reads, decompresses, and normalizes each chunk once
  instead of twice, and its blob and cache writes overlap the ingest
  instead of serializing after it. The first commit drops from minutes to
  tens of seconds on the reference world.
- The cache is populated before the blob sync and metadata commit, exactly
  as the two-pass order did; it stays derived and advisory. The crash-order
  barrier (blobs synced before metadata) is unchanged.
- Scoped commits keep the two-pass behavior (and still benefit from the
  batched blob writes and the hash-only cache). Fusing a scoped ingest with
  whole-file cache keys is out of scope.
- The cache stays hash-only in the metadata store's `region_cache` table
  (ADR-0052, ADR-0053); no separate cache keyspace, image bytes, or
  `CacheStore` API remains. Pre-release stores are recreated, not migrated.
- Amends [ADR-0034](0034-commit-as-cache-update-plus-record.md) for the
  whole-world CLI composition and [ADR-0029](0029-region-image-cache.md) for
  the hash-only keyspace; [ADR-0033](0033-cache-update-commit-free-population.md)
  stands.