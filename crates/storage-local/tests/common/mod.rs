//! Shared backend conformance flows.
//!
//! The flows target `sekai-storage` traits; backend-specific setup stays in each runner.

use sekai_storage::{
    BlobStore, MetaStore, Repository, StorageError, TreeNodes, commit_hash, empty_tree,
};
use sekai_util::{
    ChunkHash, Commit, CommitEntry, CommitId, Dimension, NamedScope, Rect, Ref, RefName,
    RegionKind, Remote, RemoteName, RepoAddress, RootHash, ScopeName, chunk_coord::ChunkCoord,
    worktree::Head,
};

const OVER: Dimension = Dimension::OVERWORLD;
const REGION: RegionKind = RegionKind::Region;

pub const fn coord(x: i32, z: i32) -> ChunkCoord {
    ChunkCoord::new(OVER, REGION, x, z)
}

const fn present(x: i32, z: i32, byte: u8) -> CommitEntry {
    CommitEntry::new(coord(x, z), Some(ChunkHash::new([byte; 32])))
}

/// Named scope CRUD: create, replace, list in name order, delete.
pub async fn scope_flow<M>(meta: &mut M)
where
    M: MetaStore,
    M::Error: core::fmt::Debug,
{
    let spawn = ScopeName::parse("spawn").unwrap();
    let hub = ScopeName::parse("hub/nether").unwrap();
    // `S` (0x53) sorts before `h` (0x68) byte-wise but after it
    // case-insensitively, and `Spawn` must not collide with `spawn`.
    let upper = ScopeName::parse("Spawn").unwrap();
    assert!(meta.lookup_scope(&spawn).await.unwrap().is_none());

    let first = NamedScope::new(
        spawn.clone(),
        vec![
            (OVER, Rect::new(0, 0, 3, 3)),
            (OVER, Rect::new(2, 2, 5, 5)),
            (Dimension::NETHER, Rect::region(-1, 0)),
            (OVER, Rect::new(-5, 2, -5, 2)),
        ],
        1_000,
    )
    .unwrap();
    meta.set_scope(&first).await.unwrap();
    let stored = meta.lookup_scope(&spawn).await.unwrap();
    // Overlapping areas stay apart: the scope is their union either way.
    assert_eq!(stored.as_ref().map(|scope| scope.areas().len()), Some(4));
    assert_eq!(stored, Some(first));

    // A replacement swaps every area but keeps the creation time.
    let replaced = NamedScope::new(spawn.clone(), vec![(OVER, Rect::region(0, 0))], 2_000).unwrap();
    meta.set_scope(&replaced).await.unwrap();
    let mut expected = replaced.clone();
    expected.created_at_ms = 1_000;
    assert_eq!(
        meta.lookup_scope(&spawn).await.unwrap(),
        Some(expected.clone())
    );

    let other = NamedScope::new(
        hub.clone(),
        vec![(Dimension::NETHER, Rect::new(0, 0, 0, 0))],
        3_000,
    )
    .unwrap();
    meta.set_scope(&other).await.unwrap();
    let shouted =
        NamedScope::new(upper.clone(), vec![(OVER, Rect::new(9, 9, 9, 9))], 4_000).unwrap();
    meta.set_scope(&shouted).await.unwrap();
    assert_eq!(
        meta.lookup_scope(&spawn).await.unwrap(),
        Some(expected),
        "names are case-sensitive"
    );
    let mut names = Vec::new();
    meta.visit_scopes(|scope| {
        names.push(scope.name.clone());
        true
    })
    .await
    .unwrap();
    assert_eq!(
        names,
        vec![upper.clone(), hub.clone(), spawn.clone()],
        "byte-wise name order"
    );

    let mut visited = 0;
    meta.visit_scopes(|_| {
        visited += 1;
        false
    })
    .await
    .unwrap();
    assert_eq!(visited, 1, "the visitor stops early");

    assert!(meta.delete_scope(&spawn).await.unwrap());
    assert!(!meta.delete_scope(&spawn).await.unwrap());
    assert!(meta.lookup_scope(&spawn).await.unwrap().is_none());
    assert_eq!(meta.lookup_scope(&hub).await.unwrap(), Some(other));
    assert_eq!(meta.lookup_scope(&upper).await.unwrap(), Some(shouted));

    // A deleted name starts over: nothing of the old record survives,
    // its creation time included.
    let reborn = NamedScope::new(
        spawn.clone(),
        vec![(Dimension::END, Rect::new(1, 2, 3, 4))],
        5_000,
    )
    .unwrap();
    meta.set_scope(&reborn).await.unwrap();
    assert_eq!(meta.lookup_scope(&spawn).await.unwrap(), Some(reborn));
}

/// Remote CRUD: create, case-sensitive lookup, name-ordered visit, and a
/// refused duplicate.
pub async fn remote_flow<M>(meta: &mut M)
where
    M: MetaStore,
    M::Error: core::fmt::Debug,
{
    let name = |raw: &str| RemoteName::parse(raw).unwrap();
    let remote = |name: &str, repo: &str, base_uri: &str| {
        Remote::new(
            RemoteName::parse(name).unwrap(),
            RepoAddress::parse(repo).unwrap(),
            base_uri.to_owned(),
        )
    };

    let origin = remote("origin", "foo/bar", "https://example.com");
    assert!(meta.lookup_remote(&origin.name).await.unwrap().is_none());
    meta.create_remote(&origin).await.unwrap();
    assert_eq!(
        meta.lookup_remote(&origin.name).await.unwrap(),
        Some(origin.clone())
    );
    assert!(meta.create_remote(&origin).await.is_err());

    for record in [
        remote("Origin", "other/repo", "https://other.example"),
        remote("hub/main", "foo/bar", "https://hub.example"),
    ] {
        meta.create_remote(&record).await.unwrap();
    }
    assert_eq!(
        meta.lookup_remote(&name("origin")).await.unwrap(),
        Some(origin.clone()),
        "names are case-sensitive"
    );
    let mut visited = Vec::new();
    meta.visit_remotes(|record| {
        visited.push(record.name.clone());
        true
    })
    .await
    .unwrap();
    assert_eq!(
        visited,
        ["Origin", "hub/main", "origin"].map(name),
        "byte-wise name order"
    );

    let mut stopped = 0;
    meta.visit_remotes(|_| {
        stopped += 1;
        false
    })
    .await
    .unwrap();
    assert_eq!(stopped, 1, "the visitor stops early");
}

/// HEAD switches as a compare-and-set onto an existing branch that still
/// names the commit read and that no other worktree's HEAD names, and
/// each refusal names what failed. Expects `meta` opened from a worktree
/// whose HEAD is on `main` at `root`, beside another worktree whose HEAD
/// names the branch `held`.
pub async fn switch_flow<M>(meta: &mut M, root: CommitId)
where
    M: MetaStore<Error = StorageError>,
{
    let name = |raw| RefName::parse(raw).unwrap();
    let on = |raw| Head::Branch(name(raw));
    let branch = |raw| Ref::branch(name(raw));
    meta.create_ref(&branch("dev"), root).await.unwrap();

    let moved = meta.create_commit(1_500, &[root]).await.unwrap();

    // Each refusal changes nothing: a stale HEAD, a missing branch, a
    // branch that moved off the commit read, and another worktree's branch.
    for (from, to, commit, refusal) in [
        ("dev", "dev", root, StorageError::HeadMoved),
        (
            "main",
            "gone",
            root,
            StorageError::UnknownRef {
                name: branch("gone"),
            },
        ),
        (
            "main",
            "dev",
            moved,
            StorageError::BranchMoved {
                name: branch("dev"),
            },
        ),
        (
            "main",
            "held",
            root,
            StorageError::BranchCheckedOut {
                name: branch("held"),
            },
        ),
    ] {
        let err = meta
            .switch_head(&on(from), &name(to), commit)
            .await
            .unwrap_err();
        // `StorageError` holds non-`PartialEq` sources, so the variant and
        // its fields compare through `Debug`.
        assert_eq!(format!("{err:?}"), format!("{refusal:?}"));
        assert_eq!(meta.head().await.unwrap(), on("main"));
    }

    meta.switch_head(&on("main"), &name("dev"), root)
        .await
        .unwrap();
    assert_eq!(meta.head().await.unwrap(), on("dev"));
    meta.switch_head(&on("dev"), &name("dev"), root)
        .await
        .unwrap();
    assert_eq!(meta.head().await.unwrap(), on("dev"));

    // The next commit lands on the branch switched to.
    let next = meta
        .apply_commit_incremental(2_000, &[root], &[])
        .await
        .unwrap()
        .id;
    let target = |record: Option<sekai_util::CommitRef>| record.map(|record| record.commit);
    assert_eq!(
        target(meta.lookup_ref(&branch("dev")).await.unwrap()),
        Some(next)
    );
    assert_eq!(
        target(meta.lookup_ref(&branch("main")).await.unwrap()),
        Some(root)
    );
}

/// `set_ref` creates a missing ref, moves an existing one atomically, and
/// refuses a missing commit.
pub async fn set_ref_flow<M>(meta: &mut M)
where
    M: MetaStore,
    M::Error: core::fmt::Debug,
{
    let first = meta.create_commit(1_000, &[]).await.unwrap();
    let second = meta.create_commit(2_000, &[first]).await.unwrap();
    let name = Ref::remote(RefName::parse("origin/main").unwrap());
    let target = async |meta: &M| {
        meta.lookup_ref(&name)
            .await
            .unwrap()
            .map(|record| record.commit)
    };

    assert_eq!(target(&*meta).await, None);
    meta.set_ref(&name, first).await.unwrap();
    assert_eq!(target(&*meta).await, Some(first));
    meta.set_ref(&name, second).await.unwrap();
    assert_eq!(target(&*meta).await, Some(second));
    let missing = CommitId([0xEE; 32]);
    assert!(meta.set_ref(&name, missing).await.is_err());
    assert_eq!(target(&*meta).await, Some(second));
}

/// `receive_objects` verifies commit hashes, parents, and roots, and
/// re-receiving the same object stream is idempotent.
pub async fn receive_objects_flow<M>(meta: &mut M)
where
    M: MetaStore,
    M::Error: core::fmt::Debug,
{
    let (root, nodes) = empty_tree();
    let parent_id = commit_hash(&[], 1_000, root);
    let parent = Commit::new(parent_id, 1_000, Vec::new(), root);
    let child_id = commit_hash(&[parent_id], 2_000, root);
    let child = Commit::new(child_id, 2_000, vec![parent_id], root);

    let bad = Commit::new(CommitId([0xEE; 32]), 1_000, Vec::new(), root);
    assert!(meta.receive_objects(&[bad], &nodes).await.is_err());

    let missing_root = RootHash::new([0xAB; 32]);
    let missing_id = commit_hash(&[], 1_000, missing_root);
    let missing = Commit::new(missing_id, 1_000, Vec::new(), missing_root);
    assert!(
        meta.receive_objects(&[missing], &TreeNodes::default())
            .await
            .is_err()
    );

    assert!(
        meta.receive_objects(core::slice::from_ref(&child), &nodes)
            .await
            .is_err()
    );
    assert!(
        meta.receive_objects(&[child.clone(), parent.clone()], &nodes)
            .await
            .is_err()
    );
    assert!(meta.lookup_commit(child_id).await.unwrap().is_none());
    assert!(meta.lookup_commit(parent_id).await.unwrap().is_none());

    meta.receive_objects(&[parent.clone(), child.clone()], &nodes)
        .await
        .unwrap();
    meta.receive_objects(&[parent.clone(), child.clone()], &nodes)
        .await
        .unwrap();
    assert_eq!(meta.lookup_commit(parent_id).await.unwrap(), Some(parent));
    assert_eq!(meta.lookup_commit(child_id).await.unwrap(), Some(child));
    assert!(meta.read_root_node(root).await.is_ok());
}

/// Commit CRUD plus point lookups.
pub async fn commit_lifecycle<M>(meta: &mut M)
where
    M: MetaStore,
    M::Error: core::fmt::Debug,
{
    assert!(meta.latest_commit().await.unwrap().is_none());
    let id = meta
        .apply_commit_incremental(1_000, &[], &[present(0, 0, 1)])
        .await
        .unwrap()
        .id;
    assert_eq!(meta.latest_commit().await.unwrap().unwrap().id, id);
    assert!(
        meta.lookup_commit(CommitId([0xFF; 32]))
            .await
            .unwrap()
            .is_none()
    );
    let row = meta.lookup_chunk(id, &coord(0, 0)).await.unwrap().unwrap();
    assert_eq!(row.blob, Some(ChunkHash::new([1; 32])));
    assert!(meta.lookup_chunk(id, &coord(1, 0)).await.unwrap().is_none());
    let listed = sekai_storage::graph::list_commits(&*meta).await.unwrap();
    assert_eq!(listed.len(), 1);
}

/// Per-commit statistics: fresh chunks, fresh tombstones, and new blobs.
pub async fn fresh_stats<M>(meta: &mut M)
where
    M: MetaStore,
    M::Error: core::fmt::Debug,
{
    use sekai_storage::graph::{CommitStats, commit_stats};
    let first = meta
        .apply_commit_incremental(1_000, &[], &[present(0, 0, 1), present(1, 0, 1)])
        .await
        .unwrap()
        .id;
    let second = meta
        .apply_commit_incremental(
            2_000,
            &[first],
            &[present(0, 0, 2), CommitEntry::new(coord(1, 0), None)],
        )
        .await
        .unwrap()
        .id;

    assert_eq!(
        commit_stats(&*meta, first).await.unwrap(),
        CommitStats {
            fresh_chunks: 2,
            fresh_tombstones: 0,
            new_blobs: 1,
            effective_chunks: 2,
        }
    );
    assert_eq!(
        commit_stats(&*meta, second).await.unwrap(),
        CommitStats {
            fresh_chunks: 1,
            fresh_tombstones: 1,
            new_blobs: 1,
            effective_chunks: 1,
        }
    );
}

/// Bulk tree reads: one node per input hash in input order, repeated
/// hashes repeat nodes, unknown hashes fail, and a wide walk visits
/// every chunk exactly once in coordinate order.
pub async fn tree_bulk_reads<M>(meta: &mut M)
where
    M: MetaStore,
    M::Error: core::fmt::Debug,
{
    use sekai_util::{DimHash, RegionHash};

    let nether = ChunkCoord::new(Dimension::NETHER, REGION, 0, 0);
    // The two overworld regions hold identical chunks, so they share
    // one region node hash.
    let id = meta
        .apply_commit_incremental(
            1_000,
            &[],
            &[
                present(0, 0, 1),
                present(32, 0, 1),
                CommitEntry::new(nether, Some(ChunkHash::new([2; 32]))),
            ],
        )
        .await
        .unwrap()
        .id;
    let root = meta.lookup_commit(id).await.unwrap().unwrap().root;
    let root_node = meta.read_root_node(root).await.unwrap();
    let over_dim = root_node.get(OVER.raw()).unwrap();
    let nether_dim = root_node.get(Dimension::NETHER.raw()).unwrap();

    let dims = meta
        .read_dim_nodes(&[nether_dim, over_dim, nether_dim])
        .await
        .unwrap();
    assert_eq!(dims.len(), 3);
    assert_eq!(dims[0], dims[2]);
    assert_ne!(dims[0], dims[1]);
    assert_eq!(dims[1], meta.read_dim_node(over_dim).await.unwrap());

    let over = meta.read_dim_node(over_dim).await.unwrap();
    let a = over.get(REGION, 0, 0).unwrap();
    let b = over.get(REGION, 1, 0).unwrap();
    assert_eq!(a, b, "identical regions share one node hash");
    let regions = meta.read_region_nodes(&[a, b]).await.unwrap();
    assert_eq!(regions.len(), 2);
    assert_eq!(regions[0], regions[1]);
    assert_eq!(regions[0].get(0, 0), Some(ChunkHash::new([1; 32])));

    assert_eq!(meta.read_dim_nodes(&[]).await.unwrap(), []);
    assert_eq!(meta.read_region_nodes(&[]).await.unwrap(), []);
    assert!(
        meta.read_dim_nodes(&[DimHash::new([0xFF; 32])])
            .await
            .is_err()
    );
    assert!(
        meta.read_region_nodes(&[RegionHash::new([0xFF; 32])])
            .await
            .is_err()
    );

    // A walk spanning the backend's read batches visits every chunk
    // exactly once, in coordinate order.
    let many: Vec<CommitEntry> = (0..1_100)
        .map(|i| present(i * 32, 0, u8::try_from(i % 251).unwrap()))
        .collect();
    let big = meta
        .apply_commit_incremental(2_000, &[id], &many)
        .await
        .unwrap()
        .id;
    let mut coords = Vec::new();
    meta.visit_commit_chunks(big, |entry| {
        coords.push(entry.coord);
        true
    })
    .await
    .unwrap();
    assert_eq!(
        coords.len(),
        1_101,
        "1100 overworld chunks plus the nether one"
    );
    assert!(coords.windows(2).all(|pair| pair[0] < pair[1]));
}

/// The history graph: parents, the walk back to the root, and the
/// snapshot inherited through the graph rather than identifier order.
pub async fn history_graph<M>(meta: &mut M)
where
    M: MetaStore,
    M::Error: core::fmt::Debug,
{
    use sekai_storage::graph::{commit_ancestors, commit_history};

    // Two independent histories: the second root shares no ancestor with
    // the first. No ref names it, so it is recorded without moving HEAD.
    let first = meta
        .apply_commit_incremental(1_000, &[], &[present(0, 0, 1)])
        .await
        .unwrap()
        .id;
    let second = meta
        .apply_commit_incremental(2_000, &[first], &[])
        .await
        .unwrap()
        .id;
    let other = meta.create_commit(3_000, &[]).await.unwrap();
    let child = meta.create_commit(4_000, &[other]).await.unwrap();

    // The graph, not the local record order, decides what a commit
    // inherits: the chunk of `first` is invisible from `child`.
    assert_eq!(meta.commit_parents(second).await.unwrap(), vec![first]);
    assert_eq!(meta.commit_parents(first).await.unwrap(), vec![]);
    assert_eq!(meta.commit_parents(child).await.unwrap(), vec![other]);
    assert_eq!(meta.commit_parents(other).await.unwrap(), vec![]);
    assert!(
        meta.lookup_chunk(child, &coord(0, 0))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        meta.lookup_chunk(second, &coord(0, 0))
            .await
            .unwrap()
            .is_some()
    );
    // A parent must exist: the graph never points at a missing commit.
    assert!(
        meta.create_commit(5_000, &[CommitId([0xFF; 32])])
            .await
            .is_err()
    );
    // A parent listed twice is recorded once, not a broken edge.
    let twice = meta.create_commit(6_000, &[first, first]).await.unwrap();
    assert_eq!(meta.commit_parents(twice).await.unwrap(), vec![first]);

    // Walking back covers the whole history, nearest first.
    assert_eq!(commit_ancestors(meta, second).await.unwrap(), vec![first]);
    assert_eq!(commit_ancestors(meta, child).await.unwrap(), vec![other]);
    let walked = commit_history(meta, second).await.unwrap();
    assert_eq!(
        walked.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![second, first]
    );
    assert_eq!(walked[0].parents, vec![first]);
    assert!(walked[1].is_root());
}

/// CAS put/fetch/dedup/visit contract.
pub async fn cas_roundtrip<C>(cas: &mut C)
where
    C: BlobStore + Send + Sync,
    C::Error: core::fmt::Debug,
{
    let hash = ChunkHash::new(sekai_util::hash_bytes(b"payload"));
    assert!(!cas.contains(&hash).await.unwrap());
    assert!(cas.put(&hash, b"payload").await.unwrap());
    assert!(!cas.put(&hash, b"payload").await.unwrap());
    assert!(cas.contains(&hash).await.unwrap());
    assert_eq!(cas.contains_batch(&[]).await.unwrap(), [] as [bool; 0]);
    assert_eq!(cas.contains_batch(&[hash]).await.unwrap(), [true]);
    // An existing hash is never rewritten, even if handed different bytes.
    assert!(!cas.put(&hash, b"replacement").await.unwrap());
    let mut out = Vec::new();
    cas.fetch_into(&hash, &mut out).await.unwrap();
    assert_eq!(out, b"payload");
    // `fetch_into` clears the buffer first.
    cas.fetch_into(&hash, &mut out).await.unwrap();
    assert_eq!(out, b"payload");
    // A batch counts only newly inserted hashes: existing hashes and
    // duplicates within the batch are deduplicated and left untouched.
    let other = ChunkHash::new(sekai_util::hash_bytes(b"other"));
    let third = ChunkHash::new(sekai_util::hash_bytes(b"third"));
    let inserted = cas
        .put_batch(vec![
            (hash, b"replacement".to_vec()),
            (other, b"other".to_vec()),
            (third, b"third".to_vec()),
            (other, b"other".to_vec()),
        ])
        .await
        .unwrap();
    assert_eq!(inserted, 2);
    for (stored, payload) in [
        (hash, &b"payload"[..]),
        (other, &b"other"[..]),
        (third, &b"third"[..]),
    ] {
        cas.fetch_into(&stored, &mut out).await.unwrap();
        assert_eq!(out, payload);
    }
    let missing = ChunkHash::new(sekai_util::hash_bytes(b"missing"));
    assert_eq!(
        cas.contains_batch(&[third, missing, hash, other])
            .await
            .unwrap(),
        [true, false, true, true]
    );
    assert_eq!(cas.put_batch(Vec::new()).await.unwrap(), 0);
    let mut count = 0;
    cas.visit_blobs(|_| {
        count += 1;
        true
    })
    .await
    .unwrap();
    assert_eq!(count, 3);
}

/// Region-image cache contract: cold misses, batch put/hash roundtrip,
/// first-image-wins dedup, and a wipe that leaves the cache cold but
/// usable.
pub async fn cache_roundtrip<M>(meta: &mut M)
where
    M: MetaStore + Send,
    M::Error: core::fmt::Debug,
{
    use sekai_util::{McaHash, RegionHash};

    let region = RegionHash::new([0x42; 32]);
    let second = RegionHash::new([0x43; 32]);
    let third = RegionHash::new([0x44; 32]);
    let image = b"undecomposed mca bytes";
    let mca_hash = McaHash::new(sekai_util::hash_bytes(image));
    let other = McaHash::new(sekai_util::hash_bytes(b"a different raw image"));

    // A cold cache answers absence, never an error.
    assert_eq!(meta.mca_hash(region).await.unwrap(), None);
    assert_eq!(meta.put_mca_hashes(&[]).await.unwrap(), 0);

    // Single puts insert once; a different raw file normalizing to the
    // same region node must not replace the stored hash.
    assert!(meta.put_mca_hash(region, mca_hash).await.unwrap());
    assert_eq!(meta.mca_hash(region).await.unwrap(), Some(mca_hash));
    assert!(!meta.put_mca_hash(region, other).await.unwrap());
    assert_eq!(meta.mca_hash(region).await.unwrap(), Some(mca_hash));

    // A batch inserts each new region once: existing regions and duplicates
    // inside the same batch keep their first image and count as existing.
    assert_eq!(
        meta.put_mca_hashes(&[
            (region, other),
            (second, mca_hash),
            (third, other),
            (second, other),
        ])
        .await
        .unwrap(),
        2
    );
    assert_eq!(meta.mca_hash(region).await.unwrap(), Some(mca_hash));
    assert_eq!(meta.mca_hash(second).await.unwrap(), Some(mca_hash));
    assert_eq!(meta.mca_hash(third).await.unwrap(), Some(other));

    // A wipe removes every entry and reports the count; the cache stays
    // cold-but-usable, and an empty wipe is a zero, never an error.
    assert_eq!(meta.clear_mca_hashes().await.unwrap(), 3);
    assert_eq!(meta.mca_hash(region).await.unwrap(), None);
    assert_eq!(meta.mca_hash(second).await.unwrap(), None);
    assert_eq!(meta.mca_hash(third).await.unwrap(), None);
    assert_eq!(meta.clear_mca_hashes().await.unwrap(), 0);
    assert_eq!(meta.put_mca_hashes(&[(region, mca_hash)]).await.unwrap(), 1);
    assert_eq!(meta.mca_hash(region).await.unwrap(), Some(mca_hash));
}

/// Torn-commit simulation: the crash order (blobs synced before the
/// metadata commit) keeps every referenced blob resolvable, while a blob
/// whose commit never landed stays in the append-only CAS as an orphan.
pub async fn torn_commit_leaves_orphans<S>(store: &mut S)
where
    S: sekai_storage::SekaiStore,
{
    let live = ChunkHash::new(sekai_util::hash_bytes(b"live"));
    let orphan = ChunkHash::new(sekai_util::hash_bytes(b"orphan"));
    assert!(store.blob_mut().put(&live, b"live").await.unwrap());
    assert!(store.blob_mut().put(&orphan, b"orphan").await.unwrap());
    // Sync-then-commit order: blobs are durable before metadata names them.
    store.blob_mut().sync().await.unwrap();
    let commit = store
        .meta_mut()
        .apply_commit_incremental(1_000, &[], &[CommitEntry::new(coord(0, 0), Some(live))])
        .await
        .unwrap()
        .id;

    // The referenced blob resolves through the committed snapshot.
    let row = store
        .meta()
        .lookup_chunk(commit, &coord(0, 0))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.blob, Some(live));
    let mut out = Vec::new();
    store.blob().fetch_into(&live, &mut out).await.unwrap();
    assert_eq!(out, b"live");

    // The orphan's commit never landed, but the append-only CAS keeps the
    // payload: nothing reclaims it, and it never became a dangling
    // reference.
    assert!(store.blob().contains(&orphan).await.unwrap());
    store.blob().fetch_into(&orphan, &mut out).await.unwrap();
    assert_eq!(out, b"orphan");
}
