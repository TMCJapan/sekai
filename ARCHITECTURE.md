# Overview & System Boundaries

## Purpose

A chunk-level deduplicated version control tool for Minecraft region
files (`.mca`), designed for frequent hot-recovery rather than long-term
archival, and a reusable Rust library for third-party server-management
software.

## Scope & Boundaries

- **In Scope**: Anvil sector parsing, chunk payload extraction, NBT
  decompression/normalization for diffing, content-addressed blob storage
  (CAS), history-graph metadata management over pluggable DB backends,
  and atomic checkout.
- **Out of Scope**: External process lifecycle, server I/O synchronization
  (`save-off`, `save-all`, `save-on`), and cron/scheduling. These belong
  exclusively to caller software or administrators - never to library crates.

## Layer Architecture

Dependencies point inward. `core` never depends on `storage`, `anvil`,
`world`, or `app`: it is pure staging policy over `util` types. The store
traits and the generic algorithms over them live in `storage`; the
orchestration that runs them lives in `app`
([ADR-0035](docs/adr/0035-cut-core-storage-edge.md)). `util` is a
dependency leaf (nothing in the workspace depends on anything through it).

```text
sekai (bin, thin: clap parse + print + exit code)
  -> sekai-app (no_std + alloc, no async runtime: orchestration over ThreadRunner and Clock)
    -> sekai-core (no_std + alloc: pure staging policy over shared types)
      -> sekai-util
    -> sekai-anvil (no_std + alloc: pure sector codec, decompress, NBT normalization)
    -> sekai-world (no_std + alloc: world access boundary - WorldTree trait, RegionFile handle)
      -> sekai-anvil + sekai-core (types only)
    -> sekai-storage (no_std + alloc: store traits + canonical tree codec + generic algorithms)
      -> sekai-util
    -> sekai-remote-client (no_std + alloc: RemoteClient trait + verified wire values + remote errors)
      -> sekai-util
  -> sekai-world-local (std: host filesystem tree - discover/observe/swap, the world lock)
    -> sekai-world + sekai-anvil + sekai-core (types only)
  -> sekai-storage-local (std + tokio: SQLite metadata/cache + sled blobs)
    -> sekai-storage + sekai-util
  -> sekai-remote-client-local (std + tokio: LocalRemoteClient over reqwest + credential handling)
    -> sekai-remote-client + sekai-remote-client-wire + sekai-util
  -> sekai-remote-client-browser (wasm32: BrowserRemoteClient over fetch + wasm-bindgen JS package)
    -> sekai-remote-client + sekai-remote-client-wire + sekai-util
sekai-remote-client-wire (no_std + alloc: shared ADR-0041 wire codec + object/JSON validation)
  -> sekai-remote-client + sekai-storage + sekai-anvil + sekai-util
sekai-util (no_std, no tokio dependency: coordinates, chunk hashes,
  history value types, the ThreadRunner/Clock boundaries) <- anvil,
  core, storage (world/app reach them through `core` re-exports)
```

| Crate                             | `std`                                 | `async`                                      | Role                                                                                                                                                                                                                                                                                                                                                                                                 |
| --------------------------------- | ------------------------------------- | -------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `sekai-util`                      | `no_std`                              | join futures (RPITIT)                        | Shared value types: coordinates, the chunk digest (`ChunkHash`, `hash_bytes`, `BytesHasher`), the region-image digest (`McaHash`), region/history/commit records, hex errors. Pure data plus total validation only. Also owns the execution boundaries: the `ThreadRunner`/`JobSet` parallelism seam (the inline `Sequential` reference runner) and the `Clock`/`Timer` clock-and-timing seam (the timing-free `Zero` baseline), all `no_std`; a host embedding composes its own (the binary's `OsThread` pool and `OsTime` clock).                                                                                    |
| `sekai-anvil`                     | `no_std` + `alloc`                    | no                                           | Pure Anvil sector codec including decompression and chunk NBT normalization. A stored sector payload becomes a `Chunk` whose `normalized_hash()` (or `normalized_hash_from_nbt()` when the caller already decompressed it) is the only public NBT-derived digest; the parser and normalized views stay internal. Owns `ChunkPayloadDiff`, the two-sided digest comparison diff flows report. Also builds `Vec<u8>` images. Compression framing is MCA spec knowledge, so it lives here. No `Path`, no `fs`. Names custom dimensions with util `Dimension`. |
| `sekai-core`                      | `no_std` + `alloc`                    | no                                           | Pure staging policy (`Previous`/`Plan`/`Ingested`/`Assembled`, `stage_present`, `assemble`) over util types; no store access. Re-exports every util type at its root, so downstream paths stay stable. `app` composes it with `anvil` for payload digests and diffs.                                                                                                                                                                               |
| `sekai-storage`                   | `no_std` + `alloc`                    | yes (RPITIT)                                 | Backend-neutral boundaries: async `BlobStore`/`MetaStore` traits (the metadata boundary includes the derived region-image cache), the canonical snapshot-tree codec they exchange, the generic tree/graph/ref/scope algorithms over `MetaStore`, the content-addressed `commit_hash` derivation, high-level `SekaiStore`/`SekaiStoreOpener` traits, and shared storage errors. A feature-gated `testing` module holds the in-memory fake. Depends on `util` only.                                                                                                                                                                  |
| `sekai-storage-local`             | `std` + tokio                         | yes                                          | Concrete local backend: `SqliteMeta` over sqlx (history plus the `region_cache` table) and `SledBlob` over sled, composed into `LocalStore`, the config version gate, the typed store config (`config.toml`, ADR-0040), and the openers. Implements the traits from `sekai-storage`. Other backends become sibling crates without touching `core`/`app`.                                                                                                                  |
| `sekai-remote-client`             | `no_std` + `alloc`                    | yes (RPITIT)                                 | Backend-neutral remote boundary: the async `RemoteClient` trait (`list_refs`, `get_commits`, history reads, repository management), validated remote ref/object/repository values, and the shared `RemoteError` surface. Concrete HTTP transports and credentials stay outside; depends on `util` only.                                                                                                                                                            |
| `sekai-remote-client-wire`        | `no_std` + `alloc`                    | no                                           | Shared ADR-0041 wire codec and validation for remote transports: fetch object-stream decoding and verification, push body encoding, ref advertisement parsing, and REST JSON resource validation. Used by both the native local client and the browser client so their rules cannot drift.                                                                                                                                                                         |
| `sekai-remote-client-local`       | `std` + tokio                         | yes                                          | Concrete local HTTP remote client: `LocalRemoteClient` holds base URI, repository address, credentials, and the reqwest client; uses the shared ADR-0041 wire codec and implements `RemoteClient`. The CLI initializes it and passes it through the trait to `sekai-app`.                                                                                                                                                                              |
| `sekai-remote-client-browser`     | `std` (wasm32 browser transport)      | yes                                          | Concrete browser remote client: `BrowserRemoteClient` implements `RemoteClient` over the Fetch API with credentialed same-origin requests and shared wire validation. On `wasm32-unknown-unknown` it exposes a `wasm-bindgen` class packaged as the site's `@sekai/remote-client-browser` JavaScript package.                                                                                                                                                    |
| `sekai-world`                     | `no_std` + `alloc`                    | no                                           | World access boundary: the `WorldTree` trait, the `RegionFile` handle, and the `WorldLock` primitives. No filesystem code.                                                                                                                                                                                                                                                                                |
| `sekai-world-local`               | `std`                                 | no                                           | Host filesystem tree: `HostWorldTree`, layout detection (vanilla, pre-26.1 Bukkit, plugin worlds), the `HostRegion` handles, the `.sekai.lock` file lock, atomic swaps, and the host `WorldError`.                                                                                                                                                                                                      |
| `sekai-app`                       | `no_std` + `alloc`, no async runtime  | yes                                          | Composition/orchestration library for third parties: store-touching commit/rebuild planning (`plan_commit`, `record_commit`, `plan_rebuild`), parallel ingest over the instance's `ThreadRunner` (default: the inline `Sequential` runner), timing and wall-clock stamps over the instance's `Clock` (default: the timing-free `Zero`), progress callbacks. Executor-agnostic: async store calls stay on the caller's executor, file work runs on the runner; a host embedding composes a parallel runner and a real clock, a `no_std`/wasm embedding keeps the defaults or supplies its own.                                                                                                            |
| `sekai` bin (`sekai-cli` package) | `std` + tokio                         | yes                                          | Thin clap wrapper over `sekai-app`; owns the `OsThread` host runner and the `OsTime` host clock it composes into the instance (`--jobs` sizes the runner). Binary name stays `sekai`; package name stays `sekai-cli` so existing CI/artifact names keep working.                                                                                                                                                                                                                                                  |

### Why `core` must not depend on `world`

- `world` is `no_std` + `alloc` like `core`, but it already depends on
  `core` types, so a reverse edge would be a package cycle (forbidden by
  Cargo).
- `world-local` is `std` for its host context (`Path`, `fs`, `mtime`); a
  `core -> world-local` edge would poison `core` with `std` and kill
  `thumbv7m`/`wasm` portability and third-party embedding.
- Correct direction: `world-local` observes the filesystem and produces `core`
  input values (`RegionKey`) through the `WorldTree` boundary; `app` feeds
  them into its own `plan_commit`. This is dependency inversion: `util` owns
  the shapes, outer crates produce them.

### The world access boundary

`world` owns the boundary between the operations and the files they
touch. A `WorldTree` names the region files it holds, derives the ones
that are missing, and hands out `RegionFile` handles: a handle reads,
sizes, fingerprints, writes, and removes one region file, and nothing
else. `sekai-world` is the boundary alone (the `WorldTree` trait, the
`RegionFile` handle, the `WorldLock` primitives); `sekai-world-local`
holds the host filesystem tree (`HostWorldTree`) behind it, mirroring
`sekai-storage`/`sekai-storage-local`. The
operations never see a path, so the flows do not depend on the tree
behind them. See
[ADR-0015](docs/adr/0015-world-region-handles.md).

### Shared value types (`sekai-util`)

Coordinates, hashes, and history records live in a leaf crate so
`anvil` and `core` name the same types without depending on each other.
The boundary rules:

- `util` holds pure data plus total validation only: no codecs, no store
  traits, no orchestration. It owns the one Blake3 primitive (`hash_bytes`,
  `BytesHasher`) so every digest in the system comes from the same
  function; `anvil` builds on it instead of linking its own. The execution
  boundaries live here too: `ThreadRunner`/`JobSet` name the parallelism
  seam the orchestration runs over, with the inline `Sequential` runner as
  the `no_std` baseline, and `Clock`/`Timer` name the clock-and-timing
  seam, with the timing-free `Zero` baseline; the host OS-thread pool and
  OS clock live in the binary (ADR-0039).
- `anvil` implements over util types (`Dimension` custom ids, `RegionKind`
  chunk families); `storage` owns the store traits, the canonical tree
  codec, and the generic algorithms over them, `core` owns the store-free
  staging policy, and `app` composes them.
- `core` re-exports every util type at its root, so downstream paths
  (`sekai_core::ChunkCoord`, ...) keep working; `world`/`app` continue to
  import shared types through `core`, while `storage` names `util`
  directly.
- Codec and NBT errors (`UnknownCompression`, `CustomCompression`,
  `ExternalBody`, decompression failures, invalid chunk NBT) are `anvil`
  errors: compression framing and chunk schema knowledge both live there.

## Data Flow

```text
commit (sekai commit fuses cache population + record for a whole-world
        scope; a partial scope runs update_cache, then commit; --no-cache
        skips population):
  cache update: world read -> normalized region node hash -> cache put
  commit:
    world: region handle -> Vec<u8> image
      -> anvil: image -> chunk payloads (captured bytes)
      -> Chunk::normalized_hash -> ChunkHash -> storage CAS put
      -> app record_commit -> storage tree merge: changed chunks into the parent snapshot tree
      -> metadata: region -> dim -> root nodes + commit row

checkout:
  app::plan_rebuild -> groups of (coord, ChunkHash)
    -> storage CAS fetch -> anvil builder -> Vec<u8> image
    -> world: region handle <- atomic swap(target, image)

diff:
  cache proof: committed region hash vs live file digest (best-effort)
    -> proven region: the committed region node answers both sides
  fallback: one world read per region file (runner threads, fanned out)
    -> Chunk::normalized_hash per requested chunk; commit side: recorded digests
  unborn HEAD: the empty snapshot is the base (every chunk added)
```

A chunk has exactly one hash: the `Chunk::normalized_hash` digest of its
normalized view (see
[Two-Layer Hashing Architecture](#two-layer-hashing-architecture)). That
digest is the CAS key and the restore path, and the diff path compares the
very same digests instead of computing a second one. NBT parsing is an
implementation detail of `anvil`; no other crate can name or call it.

## World Layouts

Three server families share the `.mca` format but not the directory
layout. Pass a server root for Bukkit-family servers or a single world
folder for vanilla ones — the same path on every run.

- Vanilla: one folder (`region/`, `DIM-1/`, `DIM1/`, and since 26.1
  `dimensions/minecraft/<name>/`).
- Bukkit-family (Bukkit/Spigot/Paper/Purpur, pre-26.1 layout): split
  folders `<base>/`, `<base>_nether/DIM-1/`, `<base>_the_end/DIM1/`,
  where `base` is `level-name` (`world` by default); each datapack
  dimension `<namespace>:<path>` gets its own sibling world folder
  `<base>_<namespace>_<path>/dimensions/<namespace>/<path>/`.
  Paper 26.1+ migrates to the vanilla layout.
- Plugin worlds (Multiverse et al.): arbitrary folders, detected by
  contents (`level.dat`, `DIM-1`/`DIM1` nesting, or kind directories
  holding region files).

Namespaces: every observed dimension is keyed by a hash of its canonical
`<namespace>:<name>` id; the default trio hashes to the `Dimension`
constants (`OVERWORLD`/`NETHER`/`END`), so ids are history-stable across
layout changes (legacy, 26.1, Bukkit) and distinct dimensions never
silently share coordinates. Trio detection runs on container roots only,
so a nested folder can never steal the vanilla namespace. Opening a tree
classifies the root and resolves one directory per observed dimension
once; operations then use those resolved handles and never re-inspect the
layout. Region handles are derivable only for the ids a tree resolved;
anything else fails loudly (`UnknownRegionPath`) instead of writing
somewhere wrong, and checkout restores those files through their
discovered folders, preferring same-dimension siblings over derived
handles when folders moved since the commit.

# Data & Hashing Model

## Two-Layer Hashing Architecture

There is one chunk hash and no free function for it. `Chunk::normalized_hash`
(and `Chunk::normalized_hash_from_nbt` when the caller already holds the
decompressed bytes) is the only way to hash a chunk; the NBT payload forms
and their normalized views are private to `sekai-anvil`. Everything else is that digest under a
different name.

- **Normalized view** (in-memory): the decoded chunk re-encoded as NBT in a
  fixed field order per format, with the volatile `LastUpdate` and
  `InhabitedTime` tags excluded (treated as absent). Decoded fields are
  written in declaration order whatever order the file held them in, and
  the compression codec never reaches the hash. Root keys a format does not
  declare are skipped on decode and never reach the hash either, so a key
  joins change detection only once its format declares it. Compounds the
  crate does not interpret (block entities, `structures`, `blending_data`,
  legacy tile entries and ticks) are hashed as their captured bytes, so
  their inner key order does count. An absent optional compound writes
  nothing, while an empty one writes its `TAG_End`, so the two never compare
  equal. The legacy view omits its empty top-level lists and arrays; the
  modern view writes them. Each format (1.18+ root and legacy `Level`) has
  its own view, so converting a chunk is a real change, never a silent
  no-op.
- **Chunk digest -> CAS key**: `normalized_hash` through `hash_bytes` is the
  `ChunkHash`. The very same digest drives `diff` output. Because volatile
  tags never enter it, a server rewriting them neither adds a blob nor
  changes the snapshot tree; checkout still writes the captured bytes back
  verbatim.

`entities`/`poi` payloads have no level-chunk schema to normalize, so they
key on their exact bytes. That identity comes from the region kind, not from
a failed decode: the payload must still be well-formed NBT.

Nothing else gets a key. A `region/` payload that does not decode into a
level chunk - corrupt, truncated, or of a schema this version does not
read - is an error at ingest rather than a raw-byte fallback, so a damaged
chunk cannot hide behind a byte-level identity that later normalizes
differently. An unknown compression codec fails the same way.

Commit IDs hash a canonical byte encoding of the parents, creation time,
and root snapshot hash
([ADR-0027](docs/adr/0027-content-addressed-snapshot-trees.md)) with the
same `hash_bytes` primitive: a different preimage, not a second hashing
layer.

## Chunk Codec Support

Region sectors frame payloads as compression-type byte + body. Supported
vanilla codecs are `1` (Gzip), `2` (Zlib), `3` (Uncompressed), and `4` (LZ4
since 24w04a, lz4-java `LZ4BlockOutputStream` framing — not standard LZ4).
Decompression lives in `sekai-anvil`: the framing byte is MCA spec
knowledge, so `anvil` exposes `decompress_into(payload, &mut out)` and
owns all codec errors — type `127` surfaces as `CustomCompression`,
`>= 128` (external `c.<x>.<z>.mcc` body) as `ExternalBody`, anything else
as `UnknownCompression`. `Chunk::normalized_hash` decompresses the sector
payload and parses the raw NBT internally with a `no_std` parser (no
`Serialize` by design); `normalized_hash_from_nbt` runs the same parse for a
payload already decompressed through `decompress_into`. Nothing outside
`sekai-anvil` sees NBT types.
Commit stores the exact captured sector payload in CAS, but derives every
key by decompressing and normalizing the chunk. Only well-formed NBT of the
kind's schema is a chunk: a `region/` payload must decode as a level chunk,
and an `entities`/`poi` payload must be a well-formed NBT compound. An
unsupported compression codec or an unparsable/unsupported payload fails
ingest; there is no raw-byte fallback.

### Chunk NBT formats

`Chunk::normalized_hash` accepts both on-disk shapes:

- **Modern** (1.18+): fields at the root, palette `sections`,
  `Heightmaps`, `Status`, plus `structures`, `PostProcessing`,
  `blending_data` and `isLightOn`, which default when absent. `Status` is
  also read under its 26.4 spelling `status`; the view always writes
  `Status`, so the rename alone is not a change, and a chunk carrying both
  spellings fails to decode.
- **Legacy** (pre-1.18): fields inside a `Level` compound, read in their
  pre-1.13 layout: per-section `Blocks`/`Add`/`Data`/`Data2` byte arrays
  (kept verbatim as owned copies, not expanded into a palette; a 1.13–1.17
  section carries a palette instead and decodes with empty arrays), a
  16-bit `HeightMap`, and
  `TerrainPopulated` mapped onto the modern `Status` vocabulary
  (`minecraft:full` / `legacy:empty` / `legacy:missing`). `DataVersion`
  is read from the root when `Level` lacks it (1.9+ writes it there).
  Decoding uses the `nanonbt` derives with `#[nbt(default)]`, because
  pre-1.9 files omit most keys; fields that own their data are required
  for that attribute, which is why the arrays are owned rather than
  borrowed.

The 1.18+ schema is decoded first; the legacy `Level` wrapper is tried
only when that read fails, so the common path pays nothing and the rare
case pays one failed pass. Each format hashes through its own normalized
view; the legacy view writes keys the modern one never does, so converting
a chunk is reported as a change rather than silently comparing equal. A
`Level` body that ends early reports `TRUNCATED_LEVEL`, which `sekai-app`
surfaces as a diagnostic naming the chunk and region file.

### Decompression plan (`anvil::decompress_into`)

- Type `3` (raw): copy body after the type byte.
- Type `2` (zlib): `miniz_oxide::inflate::decompress_to_vec_zlib_with_limit`
  (header + adler handled internally).
- Type `1` (gzip): parse the gzip header manually (magic `1F 8B`, method `8`,
  flags: `FTEXT/FHCRC/FEXTRA/FNAME/FCOMMENT`), run
  `miniz_oxide::inflate::core::decompress` over the raw deflate
  stream, require it to consume the body exactly so the 8-byte trailer
  starts where the stream ends, then verify the footer (`crc32fast` over
  output + `ISIZE`).
- Type `4` (lz4-java stream): parse the framing (see lz4-java framing spec
  in `crates/anvil/src/lib.rs`), decode each body with the `lz4_flex` block
  API (`Raw` bodies are copied), verify the per-block XXH32 checksum, stop at
  the empty (`decompressed_len == 0`) block.
- Types `127` / `>= 128` / other: `CustomCompression` / `ExternalBody` /
  `UnknownCompression` — rejected before any allocation.
- Always prefer the `*_with_limit` variants: chunk payloads are untrusted
  input and unbounded allocation is a DoS vector.

## CAS Consistency

Blobs live in their own sled keyspace (`blobs/`, the default tree keyed by
the 32-byte hash) beside `meta.sqlite`, so a store is a single directory and
a blob write is durable before any metadata names it: puts append to sled's
log, and `sync` (a log flush) is the barrier the commit runs before recording
metadata. Normalization rule updates affect only change detection - zero data
migration or blob re-indexing. See
[ADR-0024](docs/adr/0024-sled-blob-store.md).

## Region Image Cache

The cache is a table (`region_cache`) in `meta.sqlite` beside the history
tables, mapping a region node hash (the `region_tree` primary key) to the
content hash of the undecomposed `.mca` image that produced it. It exists
for the file-level
change check ADR-0023 left open: given a commit's region hash, a caller
reads the cached content hash, hashes the live file, and compares - proving
a fully covered region unchanged without decompressing or normalizing a
single chunk. A mismatch or a miss falls back to the full per-chunk path.
Only the 32-byte hash is stored, never the image itself: the proof re-reads
the live file, so the image bytes are never consulted, and storing them
would write a second copy of the whole world into derived state nothing
reads (ADR-0052).

The cache is derived state, never truth. Entries are keyed by
construction - the region node hash the file's own chunks produce - so
the cache records no absence and never decides a commit on its own, and
every entry can be recomputed from the world. A torn write or a wiped
cache therefore costs performance only; cache writes carry no crash-order
barrier and are never part of a commit transaction - the opposite of the
blob store, whose `sync` guards the commit. The first entry wins for a
given region hash (different raw files can normalize to the same region
node). `sekai cache clean` exposes the wipe as a capacity-reduction
operation: it deletes every cache row and reports the count; a later
update pass rebuilds what callers need.
See [ADR-0029](docs/adr/0029-region-image-cache.md),
[ADR-0052](docs/adr/0052-hash-only-region-cache.md), and
[ADR-0053](docs/adr/0053-meta-store-region-cache.md).

`WorldHandleMut::update_cache` is the standalone population pass: it reads
and normalizes every discovered file exactly as commit ingest does and puts
the image content hash under the file's own region node - no committed
tree is needed to confirm it, and the pass works on an unborn store. The
collected rows are written in one metadata transaction after the shared
world lock drops, so the pass pays one durable commit rather than one
fsync per file. It fails loudly on an unhashable payload or a cache write
failure, since updating the cache is its whole point. A whole-world
`sekai commit` fuses population with the record into one ingest pass
(`commit_with_cache`): each file is read, normalized, and hashed once, its
chunk payloads reach the CAS, and the same image's content hash keys its
cache entry under the region node its own chunks produce; the collected
rows are still written together in one metadata transaction before the
blob sync. A partial scope falls back to running the update pass before
recording, so a stable world leaves the commit naming exactly the hashes
just cached. `sekai commit --no-cache` records history only, leaving the
cache untouched (the same history-only choice a library caller makes by
calling `commit` without `update_cache`).
See [ADR-0033](docs/adr/0033-cache-update-commit-free-population.md),
[ADR-0034](docs/adr/0034-commit-as-cache-update-plus-record.md), and
[ADR-0051](docs/adr/0051-fused-commit-cache-population.md).

Diff and the status preview consume the cache as a best-effort proof pass:
storage reads the region hashes the commit names (`commit_region_hashes`),
the app queries each cached content hash, re-reads the live file raw, and
compares. A match proves the whole region unchanged, and a proven region
answers from its committed node without decoding a chunk - both diff sides,
or the preview's staged rows. Only the regions the operation touches are
proven, and any miss or mismatch falls back to the per-chunk path; a real
commit always ingests its changed files. See
[ADR-0031](docs/adr/0031-cache-query-region-proofs.md).

# History and State Model

## The Commit Graph

Commits form a history graph, not a timeline: every commit names the
commits it continues in `parents` (empty for the root of a history, one
entry for an ordinary commit, several for a merge). Each commit also names
its complete snapshot by root hash. The graph - not the local record order
- decides which histories a commit descends from, while its root hash
alone defines the world it restores.

Parent links are written with the commit row, in the same transaction,
and read back through `MetaStore` (`commit_parents`) or walked
to the root by the generic graph reads (`sekai_storage::graph::commit_ancestors`
/ `commit_history`). Every parent must exist, and a parent listed twice
is recorded once. `commit_history` walks in Git's default `log` order -
newest first by creation time, a parent only after the child that reached
it - and is what `log` shows. `commit_range` (`log <a>..<b>`) steps
back from both ends in turn and stops at the first commit one side
reaches after the other: the newest one both histories hold. Its cost
follows the two ends' distances to that commit, not the length of the
excluded history, and it never consults a clock, so a skewed one never
lets an excluded commit through.

Commit IDs are content-addressed: a Blake3 digest over the canonical
parents, creation time, and root snapshot hash. Observation metadata and
storage representation are excluded because they are not part of the
logical state. Input order never enters the hash - parents are sorted
before hashing - so equal worlds at equal times produce equal IDs, and
recording one twice is idempotent: the existing ID is returned without
duplicating rows or tree nodes. Backends keep a separate local record
sequence for traversal and latest-commit lookup; that sequence is never
part of the public ID. See
[ADR-0027](docs/adr/0027-content-addressed-snapshot-trees.md).

## Ref Objects

Ref objects are the store's named pointers to commits: branches,
lightweight tags, and remote-tracking refs. A ref names a commit, and a
branch moves with the history it names; a branch a HEAD names before its
first commit is _unborn_ and has no ref, as in Git. New commits land on `HEAD`, the HEAD
of the worktree the store was opened from (below). A fresh store has no
refs, and its HEAD names `main`, unborn. Remote-tracking refs mirror a
remote's branches under `refs/remotes/<remote>/<name>`; a future ref sync
updates them without touching local branches, as in Git. A tag
(`refs/tags/<name>`) is never a HEAD, so no commit moves it and it is
never unborn; it keeps no reflog. Annotated tags are not modelled.

The store keys refs by the full Git refname (`refs/heads/main`,
`refs/tags/v1`, `refs/remotes/origin/main`). Human output shows the
short name (`main`, `v1`, `origin/main`), and JSON the full refname. A
branch and a tag may share a short name, so the store's ref errors name
the full refname.

A worktree is one world the store backs up. The store's own (main)
worktree is the store root itself and stores no path, so it follows the
root under every spelling (a trailing separator, `..`, a symlink) and
across every move or copy of the store. A linked worktree is keyed by
its store link file, with the link's parent directory resolved through
the filesystem, so every spelling of the link names the same row. Each
worktree records a HEAD, which names a branch (born or unborn) or holds
a commit directly (detached). A branch is the HEAD of at most one worktree. `sekai init`
registers the store's own worktree with HEAD unborn on `main`; a
re-initialization keeps that row and its HEAD, so no separate world
registration exists. Worktrees are a local-backend feature: they name
host filesystem paths, so `sekai-storage-local` owns them alone and the
backend-neutral layers know nothing about them
([ADR-0038](docs/adr/0038-worktrees-local-only.md)). Those layers can
still read HEAD: `MetaStore::head()` returns the HEAD of the worktree the
store was opened from, and the backend alone maps an opened store to its
worktree (`LocalStore::open` opens the main worktree from the root and
a linked worktree from its store link). A store opened through a link no
worktree is registered at has no HEAD and cannot commit.

A new commit continues HEAD's commit - the trait rejects one whose
parents omit it - and HEAD moves onto the new commit in the same
transaction: the branch HEAD names moves (an unborn one is created), and
a detached HEAD moves itself. A branch any worktree's HEAD names cannot
be created, deleted, or moved by a ref operation, unborn too: only a
commit moves the branch a HEAD names, and creating the unborn branch a
HEAD names would move that HEAD (deviation: Git creates it). `app`
checks the opened worktree's HEAD before writing, so the command can
say "the current branch"; a read of the backend's checked-out state
refuses the other worktrees' before a lookup or start point, and the
write's transaction repeats the check. A non-forced branch delete
refuses a branch whose commit HEAD's history does not hold
(`storage::graph::is_ancestor`). Renaming a branch is the exception
that moves HEADs: every HEAD that names it follows the new name in the
same transaction (an unborn branch renames only its HEADs, and never
over an existing branch, even forced: its HEADs would land on that
branch's commit with no checkout; deviation: Git moves them there), and
the new name is held like any other write (deviation: Git renames onto
the unborn branch a HEAD names). Two worktrees on different branches fork
the history: each commit continues its own HEAD, not the newest commit
in the store.

A switch points the opened worktree's HEAD at another branch, as
`git switch <branch>` does; besides a commit and a branch rename, it is
the only thing that moves a HEAD. The branch must exist and no other
worktree's HEAD may name it. `app` takes the world lock and reads HEAD
under it, checks both before it touches the world, rebuilds the whole
world from the branch's commit, and only then moves HEAD, still under
that lock: moving HEAD first would leave it on the new branch over the
old world if the rebuild failed, and the next commit would record that
world on the new branch. The store moves HEAD as a compare-and-set
against the HEAD `app` read and the commit it rebuilt from, which the
branch must still name, and repeats the branch checks, in one
transaction. A commit or a switch of that world moves HEAD only under
its lock, so only a write that does not take it, such as a ref
operation or another worktree's switch, can fail the compare-and-set.
A HEAD that leaves an unborn branch leaves nothing of it, since an
unborn branch has no ref.

Refs point at commit hashes. Like Git, identity is derived from content;
a recorded commit is immutable, so a ref's target keeps resolving to the
same snapshot tree. See [ADR-0019](docs/adr/0019-ref-objects.md).

### Resolution

Commands that name a commit take a _revision_, the subset of
gitrevisions sekai adopts:

| Revision | Names |
|---|---|
| `HEAD`, `@` | the commit of the opened worktree's HEAD |
| `<64-char commit ID>` | that commit |
| `<refname>` | the commit of the one ref the name matches: a tag, a branch, or a remote-tracking ref (`v1`, `main`, `origin/main`), qualified as `tags/v1`, `heads/main`, `remotes/origin/main`, or a full refname |
| `<start>~<n>`, `<start>~` | the `n`-th first-parent ancestor of one of the above (`~` is `~1`) |

The grammar is checked when the command line is parsed (ADR-0013);
`util::Revision` holds the result and `storage::graph::resolve_revision`
resolves it against a store. A name is looked up by the gitrevisions
rules: as a full refname, under `refs/`, then as a tag, a branch, and a
remote-tracking ref. A name more than one ref matches, such as a tag
and a branch both named `main`, is an error naming every match; Git
warns and takes the first (deviation), but a backup tool does not guess
which snapshot is meant. `^`, `@{...}`, `:path`, and the other
gitrevisions forms are refused; the history is linear, so `^<n>` adds
nothing over `~`. Only one `~<n>` follows the starting point: Git chains
steps (`HEAD~~` is `HEAD~2`), but with `~` the only step, a second one
adds nothing over a larger `n`. A ref name cannot be spelled like a
commit ID (64 hex digits), so a revision never means both; Git accepts
such a name and warns on every use. HEAD on an unborn branch fails as Git words it:
`your current branch '<b>' does not have any commits yet`.

## Snapshot Tree Storage

Every commit names one complete snapshot through a root hash; trees add no
second chunk-hashing layer. Three Merkle levels below the root use
`hash_bytes` with distinct domain tags: root (dimension -> dim node), dim
(region kind and coordinates -> region node), and region (local chunk
coordinates -> `ChunkHash`). Entries sort by coordinate, and a node's
stored bytes are exactly its hash preimage.

Absence is the tombstone. A chunk missing from its region node is gone,
and a region missing from its dim node is gone. Empty child nodes are never
written; a fully emptied region leaves its dim node, and an empty dim
leaves the root. The root node itself is the commit's anchor, so an empty
world stores one canonical empty root row. Reads probe root, dim, region, and slot; commit merges
only the changed subtree paths, reusing every untouched hash. The
canonical (lowest-hash) parent is the base when a merge carries several
parents; a tree merge policy is out of scope until something creates
merges.

A scoped commit merges the parent tree with its in-scope changes only:
out-of-scope subtrees are reused by hash, never re-read. Every in-scope
file is reread on commit; a chunk whose blob matches the parent writes no
new node, so an unchanged world records one commit row and reuses the
whole tree.

## Scoped Operations

Commit, checkout, and diff accept a scope: whole world (default) or
per-dimension areas — whole dimension (`--in DIM`), chunk rectangle
(`--in DIM:x0,z0..x1,z1`), explicit chunks (`--in DIM:x,z`), or region
files (`--region DIM:RX,RZ`, rectangle sugar). Region kinds (`--kind`,
repeatable; empty means all) apply uniformly across every area, and on
their own they narrow the whole world to those families (`Scope::Kinds`).
A selection can also be saved in the store as a named scope and picked
with `--scope NAME` (ADR-0021); the CLI resolves the name to the same
filter when the command runs, so commits never record which scope
produced them. The scope is a filter, not a partition:

- Scoped commit ingests and applies changes only inside the scope.
  Out-of-scope subtrees are reused by hash from the parent snapshot, never
  reread. A scoped commit therefore reads as the truth for its scope only -
  a file deleted inside the scope removes its chunks, while anything outside
  is untouched. A file the scope covers only partly records only its
  in-scope changes; the next commit that reaches it rereads the whole file
  and picks up the rest.
- Scoped checkout rebuilds and deletes only inside the scope; files
  outside are never written, deleted, or otherwise touched.
- Multi-chunk diff resolves coordinates from the commits (or world
  state) filtered by the scope and omits chunks without differences.

## Single Source of Truth

- **Source of truth**: metadata history (`commits`, `commit_parents`,
  `root_tree`, `dim_tree`, `region_tree`) in the selected DB backend + CAS
  blobs.
- **No derived state in the source of truth**: commit decisions compare
  chunk hashes through the snapshot tree, and the history tables hold no
  cache or derived state that can drift. The region-image cache is a
  derived, rebuildable table in the metadata database, separate from
  history and never consulted for commit decisions, so wiping it costs
  performance only
  ([ADR-0029](docs/adr/0029-region-image-cache.md),
  [ADR-0053](docs/adr/0053-meta-store-region-cache.md)). Region
  fingerprints are neither stored nor computed; the primitive stays for a
  tree-structured history
  ([ADR-0023](docs/adr/0023-drop-the-fingerprint-pass.md)).

# Storage Backends

## Trait/Impl Split (backend crates)

- `sekai-storage` owns the backend-neutral boundaries: the async
  `Repository`/`MetaStore`/`BlobStore` traits (RPITIT, `Send` bounds for
  tokio), the canonical snapshot-tree codec they exchange, the generic
  tree/graph/ref/scope algorithms over `Repository`/`MetaStore`, the
  high-level `SekaiStore` (metadata + blobs) and `SekaiStoreOpener`
  (open/init entry points), and the shared `StorageError`. `Repository` is
  the shared object-graph/ref boundary a hosted backend can implement;
  `MetaStore: Repository` adds the local commit writes, worktree HEADs,
  scopes, remotes, and derived region-image cache operations. The blob adapter is async
  only and `Clone`: the CAS is append-only, so workers share it without
  exclusion and a cancelled future cannot strand a lock. `MetaStore` also
  exposes cache methods whose rows are derived state.
- `sekai-storage-local` is the concrete local backend. It owns `SqliteMeta`
  (sqlx), `SledBlob` (sled), `LocalStore`, the schemas and the config
  version gate, worktree registration, and implements the storage traits.
  Keeping sqlx and sled out of `sekai-storage` keeps the abstraction crate
  free of native database dependencies.
- New backends (mysql, postgres, embedded, in-memory, wasm) become sibling
  crates implementing the same traits (the Cloudflare D1 worker implements
  the shared `Repository`/`BlobStore` boundary for hosted repositories).
  `app` is generic over
  `SekaiInstance<T: SekaiStore>`, so adding a backend does not touch the
  staging policy or the generic algorithms. No generic `Any`-driver abstraction.
- The local backend (SQLite metadata + sled blobs) is the only one shipped.
  `sekai-storage` holds no backend modules (the `testing`
  feature's in-memory fake is test-only and never compiled into a normal
  build): it owns the traits and the locks, and stays free of a native
  database dependency. A mysql or postgres backend arrives as a sibling
  crate, never as a stub inside `sekai-storage`.

## Backend Selection

Compile-time, by crate dependency: the host composes the backend crates it
needs. `sekai-cli` depends on `sekai-storage-local` and `sekai-world-local`
directly; `sekai-app` depends on neither and stays generic over `SekaiStore`
and `WorldTree` (its tests and benches pull the local crates in as
dev-dependencies). The local backend is the only one shipped, and
`--store` names its root directory directly; there is no runtime URL
selection. A backend crate implements `SekaiStoreOpener` for its store
type, so the backend owns the location type (`SekaiStoreOpener::Path`)
that names it; the local backend reads it as a store root directory
([ADR-0036](docs/adr/0036-opener-path-associated-type.md)).

A build that carries no backend crate has no store-opening entry point at
all: `sekai-storage` ships no stand-in store, so such a build cannot open
one and says so at compile time. The world operations stay generic over
`WorldTree` and run on any tree a caller supplies; a tree's own error type
is type-erased into `AppError::World(Box<dyn Error + Send + Sync>)` at the
app boundary, so a host needs no conversion impl into the app's error type.

## Store Exclusion

Operations never lock the store. Blobs are content-addressed and
immutable, so a `put` of an existing hash is a no-op; cache puts are
insert-if-absent (the first image wins). No interleaving of writes needs
exclusion.
Metadata conflicts resolve transactionally at commit time, and content-
addressed commit IDs keep concurrent backups from colliding.

Opening the store is the one exclusive step: the blob keyspace takes a
session lock that admits a single opener per store, system-wide, for as
long as the handle lives (ADR-0024). Clones of an opened handle share that
session, so ingest workers still share the CAS without exclusion.

Only the world excludes per operation, through `WorldTree::lock`
(ADR-0014). A runner job owns its share of that lock _inside_ the job, so
a cancelled future cannot release the world while the job still writes
files; the shares drop when the job ends, and joining a run to exhaustion
waits for that release.

## Schema

Owned by the backend crate (`crates/storage-local/schema/sqlite.sql` for
metadata; `commits`, `commit_parents`, `root_tree`, `dim_tree`,
`region_tree`, `refs`, `worktrees`, `remotes`, `scopes`, `scope_areas`,
`region_cache`). One version gate covers the whole store:
`<root>/version` records the format version (`STORE_VERSION` in
`crates/storage/src/lib.rs`), read and enforced before any
database opens; pre-release policy = recreate, don't migrate. The user
config (`<root>/config.toml`, ADR-0040) sits beside the version file:
typed TOML read and written through an opened store handle, independent of
the history schema in format but reached through the same exclusive open
and version gate. Each tree table stores the canonical node bytes under
their hash; paths are three primary-key probes. The blob keyspace
(`blobs/`) keeps opaque payloads in its default tree, so it has no derived
state to reinterpret. The `region_cache` table holds derived, rebuildable
entries beside the history tables, so a version bump recreates them
without touching the source of truth. CAS stays behind the
backend-neutral trait, so an object-store backend swaps the adapter
without touching metadata code.

## Async Policy

- `async` lives in `storage`, `storage-local`, `app`, and the bin - never in
  `anvil`/`world`/`world-local` logic. `storage` defines `async fn` in traits (RPITIT,
  no `async-trait` macro, no boxing, static dispatch preserved); the
  `storage` algorithms and `app` orchestration are generic over them, so
  implementations can be `tokio`-backed while policy stays runtime-free.
  `util`'s `JobSet::join_next` is the one future below `app`: a waker-driven
  completion signal, not an executor dependency.
- Parallelism runs over `util`'s `ThreadRunner` boundary, composed into the
  instance (`SekaiInstance<S, T>`); `app` names no runtime. `run` applies
  synchronous file work per item on the runner's threads while async store
  calls stay on the caller's executor, interleaved with the joins;
  `run_async` drives async per-item futures on the caller's executor, with
  any blocking file work going back through `call` (ADR-0039).
- Pure orchestration steps (`assemble`, image building, canonical digest)
  stay synchronous.

# Checkout & I/O Invariants

- **Atomic writes & cross-device safety**: `.mca` updates go to a temp file
  **in the same directory as the target** + `fsync` + `rename`. In-place
  mutation is prohibited. `sekai-world-local::atomic_swap` is the single owner of this
  path, reached through the region handle; `anvil` only builds the `Vec<u8>`
  image.
- **Sector alignment**: writes always land on 4 KiB boundaries with header
  offset-table integrity. Reads tolerate trailing partial sectors (e.g. torn
  tails from interrupted saves, which vanilla also opens): every referenced
  sector run is validated against exact byte bounds instead, and genuinely
  corrupt runs still fail loudly with the file path attached. `world-local` never
  patches bytes.
- **Crash consistency order**: CAS blobs flushed (sled log fsynced)
  _before_ DB metadata commit, so a torn commit leaves at most orphan
  blobs, never dangling references.
- **No server orchestration in libraries**: `save-off`/`save-all`,
  scheduling, and process control belong to callers, never to `core`,
  `anvil`, `storage`, `world`, `world-local`, or `app` internals.
- **Two-phase destructive operations** (plan before apply) hold for every
  change.
