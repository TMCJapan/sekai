//! Local backend conformance: shared flows plus filesystem-specific checks.

mod common;

use sekai_storage::{
    BlobStore as _, MetaStore as _, Repository as _, SekaiStore as _, SekaiStoreOpener,
};
use sekai_storage_local::{LocalStore, worktree::Worktree};
use sekai_util::{
    ChunkHash, CommitEntry, Dimension, RefName, RegionHash, RegionKind, chunk_coord::ChunkCoord,
    worktree::Head,
};
use std::path::Path;

/// A temp dir whose name starts with the calling test's name (tempfile
/// appends a random suffix), removed when its guard is dropped at the end
/// of the test, panics included.
fn tempdir(name: &str) -> (std::path::PathBuf, tempfile::TempDir) {
    let guard = tempfile::Builder::new()
        .prefix(&format!("sekai-{name}-"))
        .tempdir()
        .unwrap();
    (guard.path().to_path_buf(), guard)
}

async fn init(dir: impl AsRef<Path>) -> sekai_storage_local::LocalStore {
    LocalStore::init(dir).await.unwrap()
}

#[tokio::test]
async fn sqlite_commit_lifecycle() {
    let (dir, _guard) = tempdir("lifecycle");
    let mut store = init(&dir).await;
    common::commit_lifecycle(store.meta_mut()).await;
}

#[tokio::test]
async fn sqlite_scope_flow() {
    let (dir, _guard) = tempdir("scopes");
    let mut store = init(&dir).await;
    common::scope_flow(store.meta_mut()).await;
}

#[tokio::test]
async fn sqlite_remote_flow() {
    let (dir, _guard) = tempdir("remotes");
    let mut store = init(&dir).await;
    common::remote_flow(store.meta_mut()).await;
}

#[tokio::test]
async fn sqlite_set_ref_flow() {
    let (dir, _guard) = tempdir("set-ref");
    let mut store = init(&dir).await;
    common::set_ref_flow(store.meta_mut()).await;
}

#[tokio::test]
async fn sqlite_receive_objects_flow() {
    let (dir, _guard) = tempdir("receive-objects");
    let mut store = init(&dir).await;
    common::receive_objects_flow(store.meta_mut()).await;
}

#[tokio::test]
async fn sqlite_fresh_stats() {
    let (dir, _guard) = tempdir("fresh");
    let mut store = init(&dir).await;
    common::fresh_stats(store.meta_mut()).await;
}

#[tokio::test]
async fn sqlite_switch_flow() {
    let (dir, _guard) = tempdir("switch");
    let mut store = init(dir.join("store")).await;
    let root = store
        .meta_mut()
        .apply_commit(1_000, &[], &[])
        .await
        .unwrap();
    let held = sekai_util::Ref::branch(RefName::parse("held").unwrap());
    store.meta_mut().create_ref(&held, root).await.unwrap();
    store
        .add_worktree(dir.join("held.sekai"), on_branch("held"))
        .await
        .unwrap();
    common::switch_flow(store.meta_mut(), root).await;
}

#[tokio::test]
async fn sqlite_tree_bulk_reads() {
    let (dir, _guard) = tempdir("bulk-reads");
    let mut store = init(&dir).await;
    common::tree_bulk_reads(store.meta_mut()).await;
}

/// A vanished coordinate stops resolving: absence is the tombstone, and the
/// snapshot walk a checkout plan is built from drops the coordinate instead
/// of asking for a blob.
#[tokio::test]
async fn sqlite_tombstones_shape_and_walk_drop() {
    let (dir, _guard) = tempdir("tombstones");
    let mut store = init(&dir).await;
    let meta = store.meta_mut();
    let present = ChunkCoord::new(Dimension::OVERWORLD, RegionKind::Region, 0, 0);
    let gone = ChunkCoord::new(Dimension::OVERWORLD, RegionKind::Region, 1, 0);
    let first = meta
        .apply_commit_incremental(
            1_000,
            &[],
            &[
                CommitEntry::new(present, Some(ChunkHash::new([1; 32]))),
                CommitEntry::new(gone, Some(ChunkHash::new([2; 32]))),
            ],
        )
        .await
        .unwrap()
        .id;
    let second = meta
        .apply_commit_incremental(2_000, &[first], &[CommitEntry::new(gone, None)])
        .await
        .unwrap()
        .id;

    assert!(meta.lookup_chunk(second, &gone).await.unwrap().is_none());
    assert_eq!(
        meta.lookup_chunk(second, &present).await.unwrap(),
        Some(CommitEntry::new(present, Some(ChunkHash::new([1; 32]))))
    );

    let mut visited = Vec::new();
    meta.visit_commit_chunks(second, |entry| {
        visited.push(*entry);
        true
    })
    .await
    .unwrap();
    assert_eq!(
        visited,
        vec![CommitEntry::new(present, Some(ChunkHash::new([1; 32])))]
    );
}

#[tokio::test]
async fn sqlite_history_graph() {
    let (dir, _guard) = tempdir("graph");
    let mut store = init(&dir).await;
    common::history_graph(store.meta_mut()).await;
}

#[tokio::test]
async fn sqlite_cas_roundtrip() {
    let (dir, _guard) = tempdir("cas");
    let mut store = init(&dir).await;
    common::cas_roundtrip(store.blob_mut()).await;
}

#[tokio::test]
async fn cache_roundtrip() {
    let (dir, _guard) = tempdir("cache");
    let mut store = init(&dir).await;
    common::cache_roundtrip(store.meta_mut()).await;
}

#[tokio::test]
async fn sqlite_torn_commit_leaves_orphans() {
    let (dir, _guard) = tempdir("torn-commit");
    let mut store = init(&dir).await;
    common::torn_commit_leaves_orphans(&mut store).await;
}

#[tokio::test]
async fn visit_lists_stored_hashes_and_missing_fetch_clears() {
    let (dir, _guard) = tempdir("visit");
    let mut store = init(&dir).await;
    let blobs = store.blob_mut();
    let hash = ChunkHash::new(sekai_util::hash_bytes(b"real"));
    assert!(blobs.put(&hash, b"real").await.unwrap());
    // The keyspace has no file names to skip, so visiting every key is the
    // whole story; a missing hash is a read error, not an ignorable name.
    let mut seen = Vec::new();
    blobs
        .visit_blobs(|h| {
            seen.push(*h);
            true
        })
        .await
        .unwrap();
    assert_eq!(seen, vec![hash]);
    let mut out = vec![1u8, 2, 3];
    let err = blobs
        .fetch_into(&ChunkHash::new([9; 32]), &mut out)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        sekai_storage::StorageError::BlobMissing { .. }
    ));
    assert!(out.is_empty(), "a failed fetch clears the buffer");
}

/// The blob keyspace is a sled directory beside `meta.sqlite`, its default
/// tree keyed by the blob hashes alone.
#[tokio::test]
async fn blob_database_is_created() {
    let (dir, _guard) = tempdir("blob-created");
    let mut store = init(&dir).await;
    let hash = ChunkHash::new(sekai_util::hash_bytes(b"payload"));
    assert!(store.blob_mut().put(&hash, b"payload").await.unwrap());
    store.blob_mut().sync().await.unwrap();
    drop(store);

    let blob_path = dir.join("blobs");
    assert!(blob_path.is_dir());
    let db = sled::open(&blob_path).unwrap();
    assert_eq!(
        db.get(hash.as_bytes()).unwrap().unwrap().as_ref(),
        b"payload"
    );
    assert_eq!(db.tree_names().len(), 1);
    drop(db);
    let _store = LocalStore::open(&dir).await.unwrap();
}

/// The region-image cache lives in `meta.sqlite` beside the history, not in
/// a separate keyspace: only the content hash is stored (ADR-0052, ADR-0053).
#[tokio::test]
async fn cache_lives_in_the_metadata_database() {
    let (dir, _guard) = tempdir("cache-created");
    let mut store = init(&dir).await;
    let region = RegionHash::new([7; 32]);
    let image = b"mca image";
    let mca_hash = sekai_util::McaHash::new(sekai_util::hash_bytes(image));
    assert_eq!(
        store
            .meta_mut()
            .put_mca_hashes(&[(region, mca_hash)])
            .await
            .unwrap(),
        1
    );
    assert!(!dir.join("cache").exists());
    drop(store);

    let store = LocalStore::open(&dir).await.unwrap();
    assert_eq!(store.meta().mca_hash(region).await.unwrap(), Some(mca_hash));
}

/// A wiped cache leaves the metadata database openable and usable.
#[tokio::test]
async fn cache_clear_keeps_the_store_openable() {
    let (dir, _guard) = tempdir("cache-clear");
    let mut store = init(&dir).await;
    let region = RegionHash::new([7; 32]);
    let image = b"mca image";
    let mca_hash = sekai_util::McaHash::new(sekai_util::hash_bytes(image));
    assert_eq!(
        store
            .meta_mut()
            .put_mca_hashes(&[(region, mca_hash)])
            .await
            .unwrap(),
        1
    );
    assert_eq!(store.meta_mut().clear_mca_hashes().await.unwrap(), 1);
    drop(store);

    let store = LocalStore::open(&dir).await.unwrap();
    assert_eq!(store.meta().mca_hash(region).await.unwrap(), None);
}

/// Init materializes `version` with the current `STORE_VERSION`, and a
/// re-init keeps the existing file instead of rewriting it.
#[tokio::test]
async fn init_writes_version_and_reinit_keeps_it() {
    let (dir, _guard) = tempdir("version-init");
    let store = init(&dir).await;
    drop(store);
    let version = dir.join("version");
    assert_eq!(
        std::fs::read_to_string(&version).unwrap(),
        format!("{}\n", sekai_storage_local::version::STORE_VERSION)
    );

    // A spelling only a preserved file can carry (no trailing newline):
    // re-init must not rewrite it.
    let kept = sekai_storage_local::version::STORE_VERSION.to_string();
    std::fs::write(&version, &kept).unwrap();
    let store = LocalStore::init(&dir).await.unwrap();
    drop(store);
    assert_eq!(std::fs::read_to_string(&version).unwrap(), kept);
}

/// A future store version is refused loudly instead of reinterpreted.
#[tokio::test]
async fn open_gates_the_store_version() {
    let (dir, _guard) = tempdir("version-gate");
    let store = init(&dir).await;
    drop(store);
    std::fs::write(dir.join("version"), "99\n").unwrap();
    let err = LocalStore::open(&dir).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::UnsupportedSchema { found: 99, supported }
                if supported == i64::from(sekai_storage_local::version::STORE_VERSION)
        ),
        "unexpected error: {err}"
    );
}

/// A store from before worktrees were registered (version 2) is refused,
/// not migrated.
#[tokio::test]
async fn open_refuses_a_version_2_store() {
    let (dir, _guard) = tempdir("version-2");
    let store = init(&dir).await;
    drop(store);
    std::fs::write(dir.join("version"), "2\n").unwrap();
    let err = LocalStore::open(&dir).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::UnsupportedSchema { found: 2, .. }
        ),
        "unexpected error: {err}"
    );
}

/// A store from before remotes were stored (version 7) is refused, not
/// migrated.
#[tokio::test]
async fn open_refuses_a_version_7_store() {
    let (dir, _guard) = tempdir("version-7");
    let store = init(&dir).await;
    drop(store);
    std::fs::write(dir.join("version"), "7\n").unwrap();
    let err = LocalStore::open(&dir).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::UnsupportedSchema { found: 7, .. }
        ),
        "unexpected error: {err}"
    );
}

/// A store from before hash BLOB lengths were enforced (version 9) is
/// refused, not migrated.
#[tokio::test]
async fn open_refuses_a_version_9_store() {
    let (dir, _guard) = tempdir("version-9");
    let store = init(&dir).await;
    drop(store);
    std::fs::write(dir.join("version"), "9\n").unwrap();
    let err = LocalStore::open(&dir).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::UnsupportedSchema { found: 9, .. }
        ),
        "unexpected error: {err}"
    );
}

/// A store from before the region-image cache moved into the metadata
/// database (version 8) is refused, not migrated.
#[tokio::test]
async fn open_refuses_a_version_8_store() {
    let (dir, _guard) = tempdir("version-8");
    let store = init(&dir).await;
    drop(store);
    std::fs::write(dir.join("version"), "8\n").unwrap();
    let err = LocalStore::open(&dir).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::UnsupportedSchema { found: 8, .. }
        ),
        "unexpected error: {err}"
    );
}

/// A store from before tags were accepted (version 6) is refused, not
/// migrated.
#[tokio::test]
async fn open_refuses_a_version_6_store() {
    let (dir, _guard) = tempdir("version-6");
    let store = init(&dir).await;
    drop(store);
    std::fs::write(dir.join("version"), "6\n").unwrap();
    let err = LocalStore::open(&dir).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::UnsupportedSchema { found: 6, .. }
        ),
        "unexpected error: {err}"
    );
}

/// A store from before remote-tracking refs were accepted (version 5) is
/// refused, not migrated.
#[tokio::test]
async fn open_refuses_a_version_5_store() {
    let (dir, _guard) = tempdir("version-5");
    let store = init(&dir).await;
    drop(store);
    std::fs::write(dir.join("version"), "5\n").unwrap();
    let err = LocalStore::open(&dir).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::UnsupportedSchema { found: 5, .. }
        ),
        "unexpected error: {err}"
    );
}

/// A store from before refs were keyed by full refname (version 1) is
/// refused, not migrated.
#[tokio::test]
async fn open_refuses_a_version_1_store() {
    let (dir, _guard) = tempdir("version-1");
    let store = init(&dir).await;
    drop(store);
    std::fs::write(dir.join("version"), "1\n").unwrap();
    let err = LocalStore::open(&dir).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::UnsupportedSchema { found: 1, .. }
        ),
        "unexpected error: {err}"
    );
}

/// Re-initializing a store of another version is refused before any
/// database opens, as open refuses it.
#[tokio::test]
async fn reinit_gates_the_store_version() {
    let (dir, _guard) = tempdir("version-reinit");
    let store = init(&dir).await;
    drop(store);
    std::fs::write(dir.join("version"), "99\n").unwrap();
    let err = LocalStore::init(&dir).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::UnsupportedSchema { found: 99, .. }
        ),
        "unexpected error: {err}"
    );
}

/// A malformed version file fails loudly instead of being reinterpreted.
#[tokio::test]
async fn open_of_a_malformed_version_fails() {
    let (dir, _guard) = tempdir("version-malformed");
    let store = init(&dir).await;
    drop(store);
    std::fs::write(dir.join("version"), "one\n").unwrap();
    let err = LocalStore::open(&dir).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::Backend {
                backend: "version file",
                ..
            }
        ),
        "unexpected error: {err}"
    );
}

/// `version` is part of the layout markers: a store without one is not
/// openable, and nothing is opened or created to find that out.
#[tokio::test]
async fn open_of_a_store_without_version_fails() {
    let (dir, _guard) = tempdir("version-missing");
    let store = init(&dir).await;
    drop(store);
    std::fs::remove_file(dir.join("version")).unwrap();
    assert!(!sekai_storage_local::local_store_exists(&dir));
    let err = LocalStore::open(&dir).await.unwrap_err();
    assert!(
        matches!(err, sekai_storage::StorageError::StoreMissing { .. }),
        "unexpected error: {err}"
    );
}

/// sled admits a single opener per keyspace: a second open fails while the
/// first handle lives, and succeeds once it is gone.
#[tokio::test]
async fn a_live_blob_keyspace_refuses_a_second_opener() {
    let (dir, _guard) = tempdir("exclusive");
    let store = init(&dir).await;
    let err = LocalStore::open(&dir).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::Backend {
                backend: "sled",
                ..
            }
        ),
        "unexpected error: {err}"
    );
    drop(store);
    let _store = LocalStore::open(&dir).await.unwrap();
}

/// Only `LocalStore::init` materializes a store; `LocalStore::open` must fail loudly on
/// a root that was never initialized and leave nothing behind (issue #80).
#[tokio::test]
async fn open_of_a_missing_store_fails_without_creating_it() {
    let (base, _guard) = tempdir("missing");
    let dir = base.join("store");
    assert!(!sekai_storage_local::local_store_exists(&dir));
    let err = LocalStore::open(&dir).await.unwrap_err();
    assert!(
        matches!(&err, sekai_storage::StorageError::StoreMissing { path } if Path::new(path) == dir),
        "unexpected error: {err}"
    );
    assert!(!dir.exists(), "a failed open must not create anything");

    let store = LocalStore::init(&dir).await.unwrap();
    assert!(dir.join("version").is_file());
    assert!(dir.join("meta.sqlite").is_file());
    assert!(dir.join("blobs/conf").is_file());
    assert!(!dir.join("cache").exists());
    assert!(sekai_storage_local::local_store_exists(&dir));
    // The keyspace admits one opener: release the init handle first.
    drop(store);
    let _store = LocalStore::open(&dir).await.unwrap();
}

/// The opener trait accepts any `AsRef<Path>` holder, not just strings, and
/// keeps the open/init exclusivity of the free functions (issue #80).
#[tokio::test]
async fn opener_trait_takes_path_like_locations() {
    let (base, _guard) = tempdir("opener-trait");
    let dir = base.join("store");

    let err = LocalStore::open(&dir).await.unwrap_err();
    assert!(
        matches!(&err, sekai_storage::StorageError::StoreMissing { path } if Path::new(path) == dir),
        "unexpected error: {err}"
    );
    assert!(!dir.exists(), "a failed open must not create anything");

    let store = LocalStore::init(dir.clone()).await.unwrap();
    assert!(sekai_storage_local::local_store_exists(&dir));
    // The keyspace admits one opener: release the init handle first.
    drop(store);

    let url = dir.to_string_lossy().into_owned();
    let store = LocalStore::open(url.as_str()).await.unwrap();
    drop(store);
    let _store = LocalStore::open(dir.as_path()).await.unwrap();
}

/// A plain file at the store location is a link: its content names the real
/// root, and every component (meta, blobs) resolves from there. The link
/// shares the target's keyspace exclusion, and nothing is created beside the
/// link.
#[tokio::test]
async fn open_follows_a_store_link_file() {
    let (base, _guard) = tempdir("store-link");
    let real = base.join("real-store");
    let mut store = init(&real).await;
    let hash = ChunkHash::new(sekai_util::hash_bytes(b"payload"));
    assert!(store.blob_mut().put(&hash, b"payload").await.unwrap());
    store.blob_mut().sync().await.unwrap();
    drop(store);

    let world = base.join("world");
    std::fs::create_dir_all(&world).unwrap();
    let link = world.join(".sekai");
    std::fs::write(&link, format!("{}\n", real.display())).unwrap();

    let mut store = LocalStore::open(&link).await.unwrap();
    // The same keyspace: the real root refuses a second opener while the
    // link handle lives.
    let err = LocalStore::open(&real).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::Backend {
                backend: "sled",
                ..
            }
        ),
        "unexpected error: {err}"
    );
    let mut out = Vec::new();
    store.blob_mut().fetch_into(&hash, &mut out).await.unwrap();
    assert_eq!(out, b"payload");
    drop(store);

    assert!(!world.join("version").exists());
    assert!(!world.join("meta.sqlite").exists());
    let _store = LocalStore::open(&real).await.unwrap();
}

/// A relative link target resolves against the link's parent directory, not
/// the process working directory, so a moved folder keeps working.
#[tokio::test]
async fn open_resolves_a_relative_store_link_against_its_parent() {
    let (base, _guard) = tempdir("store-link-relative");
    let real = base.join("real-store");
    let store = init(&real).await;
    drop(store);

    let world = base.join("world");
    std::fs::create_dir_all(&world).unwrap();
    let link = world.join(".sekai");
    std::fs::write(&link, "../real-store").unwrap();
    let _store = LocalStore::open(&link).await.unwrap();
}

/// An empty link file fails loudly instead of opening the link's own folder
/// or the working directory.
#[tokio::test]
async fn open_of_an_empty_store_link_fails() {
    let (base, _guard) = tempdir("store-link-empty");
    let link = base.join(".sekai");
    std::fs::write(&link, "  \n").unwrap();
    let err = LocalStore::open(&link).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::Backend {
                backend: "store link",
                ..
            }
        ),
        "unexpected error: {err}"
    );
}

/// A link to an uninitialized root reports the resolved target and creates
/// nothing, as a direct open of a missing store does.
#[tokio::test]
async fn open_of_a_store_link_to_a_missing_root_fails_without_creating_it() {
    let (base, _guard) = tempdir("store-link-missing");
    let target = base.join("real-store");
    let link = base.join(".sekai");
    std::fs::write(&link, format!("{}\n", target.display())).unwrap();
    let err = LocalStore::open(&link).await.unwrap_err();
    assert!(
        matches!(&err, sekai_storage::StorageError::StoreMissing { path } if Path::new(path) == target),
        "unexpected error: {err}"
    );
    assert!(!target.exists(), "a failed open must not create anything");
}

/// A link is followed once: a target that is itself a link file is not a
/// store root, so the open fails instead of chasing the chain.
#[tokio::test]
async fn open_does_not_chain_store_links() {
    let (base, _guard) = tempdir("store-link-chain");
    let real = base.join("real-store");
    let store = init(&real).await;
    drop(store);
    let second = base.join("second-link");
    std::fs::write(&second, format!("{}\n", real.display())).unwrap();
    let first = base.join("first-link");
    std::fs::write(&first, format!("{}\n", second.display())).unwrap();

    let err = LocalStore::open(&first).await.unwrap_err();
    assert!(
        matches!(&err, sekai_storage::StorageError::StoreMissing { path } if Path::new(path) == second),
        "unexpected error: {err}"
    );
}

/// The version gate runs on the resolved root: a link cannot smuggle an
/// unsupported store past the check.
#[tokio::test]
async fn open_of_a_store_link_gates_the_target_version() {
    let (base, _guard) = tempdir("store-link-version");
    let real = base.join("real-store");
    let store = init(&real).await;
    drop(store);
    std::fs::write(real.join("version"), "99\n").unwrap();
    let link = base.join(".sekai");
    std::fs::write(&link, format!("{}\n", real.display())).unwrap();
    let err = LocalStore::open(&link).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::UnsupportedSchema { found: 99, .. }
        ),
        "unexpected error: {err}"
    );
}

/// A link whose content is not UTF-8 fails as an I/O error naming the link,
/// never as a lossy path.
#[tokio::test]
async fn open_of_a_non_utf8_store_link_fails() {
    let (base, _guard) = tempdir("store-link-non-utf8");
    let link = base.join(".sekai");
    std::fs::write(&link, [0xff, 0xfe]).unwrap();
    let err = LocalStore::open(&link).await.unwrap_err();
    assert!(
        matches!(&err, sekai_storage::StorageError::Io { path, .. } if Path::new(path) == link),
        "unexpected error: {err}"
    );
}

/// The HEAD a fresh worktree starts on: unborn, on the default branch.
fn on_main() -> Head {
    Head::Branch(RefName::default_branch())
}

fn on_branch(raw: &str) -> Head {
    Head::Branch(RefName::parse(raw).unwrap())
}

/// The store's own worktree as a store opened at `root` lists it: at the
/// absolute root, with HEAD unborn on the default branch as init leaves it.
fn main_worktree(root: impl AsRef<Path>) -> Worktree {
    Worktree {
        path: std::path::absolute(root).unwrap(),
        main: true,
        head: on_main(),
    }
}

/// A linked worktree as the store lists it: keyed by the link with its
/// parent directory resolved through the filesystem.
fn linked_worktree(link: impl AsRef<Path>, head: Head) -> Worktree {
    Worktree {
        path: link_key(link),
        main: false,
        head,
    }
}

/// The location a link at `link` is keyed by. Windows resolves to the
/// verbatim form, which keys drop.
fn link_key(link: impl AsRef<Path>) -> std::path::PathBuf {
    let link = link.as_ref();
    let parent = std::fs::canonicalize(link.parent().unwrap()).unwrap();
    let parent = parent.to_str().unwrap();
    let parent = parent.strip_prefix(r"\\?\").unwrap_or(parent);
    Path::new(parent).join(link.file_name().unwrap())
}

/// `add_worktree` writes a store link naming the store's absolute root,
/// registers the link path with its HEAD, and open follows that link
/// back to the same store.
#[tokio::test]
async fn add_worktree_writes_a_link_open_follows() {
    let (base, _guard) = tempdir("worktree-add");
    let real = base.join("real-store");
    let store = init(&real).await;

    let world = base.join("world");
    std::fs::create_dir_all(&world).unwrap();
    let link = world.join(".sekai");
    store
        .add_worktree(&link, on_branch("feature"))
        .await
        .unwrap();

    let content = std::fs::read_to_string(&link).unwrap();
    let root = std::path::absolute(&real).unwrap();
    assert_eq!(content.trim(), root.to_str().unwrap());
    let expected = [
        main_worktree(&real),
        linked_worktree(&link, on_branch("feature")),
    ];
    assert_eq!(store.worktrees().await.unwrap(), expected);
    drop(store);
    let store = LocalStore::open(&link).await.unwrap();
    assert_eq!(store.worktrees().await.unwrap(), expected);
    assert_eq!(store.meta().head().await.unwrap(), on_branch("feature"));
}

/// Registering a worktree never clobbers what is already at the location,
/// and the worktree directory is not materialized: a missing parent fails
/// without creating anything. A refused registration leaves no row: the
/// insert rolls back when the link write fails, and no link is written
/// when the insert fails.
#[tokio::test]
async fn add_worktree_refuses_existing_and_missing_locations() {
    let (base, _guard) = tempdir("worktree-refusal");
    let real = base.join("real-store");
    let store = init(&real).await;

    let link = base.join(".sekai");
    std::fs::write(&link, "keep me").unwrap();
    let err = store
        .add_worktree(&link, on_branch("feature"))
        .await
        .unwrap_err();
    assert!(
        matches!(err, sekai_storage::StorageError::Io { .. }),
        "unexpected error: {err}"
    );
    assert_eq!(std::fs::read_to_string(&link).unwrap(), "keep me");

    // The store root is a directory: the exclusive link write refuses
    // it, and the row it inserted rolls back.
    let err = store
        .add_worktree(&real, on_branch("other"))
        .await
        .unwrap_err();
    assert!(
        matches!(err, sekai_storage::StorageError::Io { .. }),
        "unexpected error: {err}"
    );

    let missing = base.join("missing").join(".sekai");
    let err = store
        .add_worktree(&missing, on_branch("other"))
        .await
        .unwrap_err();
    assert!(
        matches!(err, sekai_storage::StorageError::Io { .. }),
        "unexpected error: {err}"
    );
    assert!(!base.join("missing").exists());
    assert_eq!(store.worktrees().await.unwrap(), [main_worktree(&real)]);
}

/// A failed link write rolls back the row it inserted: removing the
/// obstacle and retrying completes the registration instead of failing
/// on a leftover row.
#[tokio::test]
async fn add_worktree_rolls_back_a_failed_link_write() {
    let (base, _guard) = tempdir("worktree-rollback");
    let real = base.join("real-store");
    let store = init(&real).await;

    let link = base.join(".sekai");
    std::fs::write(&link, "keep me").unwrap();
    assert!(
        store
            .add_worktree(&link, on_branch("feature"))
            .await
            .is_err()
    );
    assert_eq!(store.worktrees().await.unwrap(), [main_worktree(&real)]);

    std::fs::remove_file(&link).unwrap();
    store
        .add_worktree(&link, on_branch("feature"))
        .await
        .unwrap();
    let root = std::path::absolute(&real).unwrap();
    assert_eq!(
        std::fs::read_to_string(&link).unwrap().trim(),
        root.to_str().unwrap()
    );
    assert_eq!(
        store.worktrees().await.unwrap(),
        [
            main_worktree(&real),
            linked_worktree(&link, on_branch("feature")),
        ]
    );
}

/// A branch is the HEAD of at most one worktree: the store itself holds
/// `main`, and a second registration on any already-checked-out branch
/// is refused and writes no row.
#[tokio::test]
async fn add_worktree_refuses_a_branch_already_checked_out() {
    let (base, _guard) = tempdir("worktree-head-clash");
    let store = init(base.join("real-store")).await;

    let first = base.join("first");
    std::fs::create_dir_all(&first).unwrap();
    store
        .add_worktree(first.join(".sekai"), on_branch("feature"))
        .await
        .unwrap();

    for (name, head) in [("second", on_branch("feature")), ("third", on_main())] {
        let world = base.join(name);
        std::fs::create_dir_all(&world).unwrap();
        let err = store
            .add_worktree(world.join(".sekai"), head)
            .await
            .unwrap_err();
        assert!(
            matches!(err, sekai_storage::StorageError::Backend { .. }),
            "unexpected error: {err}"
        );
        // The refused insert never reached the link write.
        assert!(!world.join(".sekai").exists());
    }
    assert_eq!(store.worktrees().await.unwrap().len(), 2);
}

/// Detached HEADs may share a commit: only branch HEADs are exclusive.
#[tokio::test]
async fn add_worktree_allows_detached_heads_on_one_commit() {
    let (base, _guard) = tempdir("worktree-detached");
    let mut store = init(base.join("real-store")).await;
    let commit = store
        .meta_mut()
        .apply_commit(1_000, &[], &[])
        .await
        .unwrap();

    for name in ["a", "b"] {
        let world = base.join(name);
        std::fs::create_dir_all(&world).unwrap();
        store
            .add_worktree(world.join(".sekai"), Head::Detached(commit))
            .await
            .unwrap();
    }
    assert_eq!(store.worktrees().await.unwrap().len(), 3);
}

/// Init registers the store itself as its main worktree, keyed by the
/// absolute store root with HEAD unborn on `main`; a re-init keeps the
/// row and its HEAD.
#[tokio::test]
async fn init_registers_the_store_as_its_own_worktree() {
    let (dir, _guard) = tempdir("worktree-init");
    let store = init(&dir).await;
    let expected = [main_worktree(&dir)];
    assert_eq!(store.worktrees().await.unwrap(), expected);
    drop(store);

    let store = LocalStore::init(&dir).await.unwrap();
    assert_eq!(store.worktrees().await.unwrap(), expected);
}

/// A linked worktree is keyed by its link with symlinks resolved, so a
/// link registered through a symlinked folder lists at its real location
/// and opens from either spelling.
#[cfg(unix)]
#[tokio::test]
async fn linked_worktree_keys_resolve_symlinks() {
    let (base, _guard) = tempdir("worktree-symlink");
    let real = base.join("real");
    std::fs::create_dir_all(real.join("world")).unwrap();
    let alias = base.join("alias");
    std::os::unix::fs::symlink(&real, &alias).unwrap();

    let store = init(base.join("store")).await;
    store
        .add_worktree(alias.join("world/.sekai"), on_branch("feature"))
        .await
        .unwrap();
    let expected = [
        main_worktree(base.join("store")),
        linked_worktree(real.join("world/.sekai"), on_branch("feature")),
    ];
    assert_eq!(store.worktrees().await.unwrap(), expected);
    drop(store);
    for link in [alias.join("world/.sekai"), real.join("world/.sekai")] {
        let store = LocalStore::open(&link).await.unwrap();
        assert_eq!(store.worktrees().await.unwrap(), expected);
        assert_eq!(store.meta().head().await.unwrap(), on_branch("feature"));
    }
}

/// Every spelling of a linked worktree's store link names its row:
/// relative, with `.` and `..` components, or through a symlinked folder.
#[tokio::test]
async fn a_link_names_its_worktree_under_any_spelling() {
    let (base, _guard) = tempdir("worktree-link-spelling");
    let store = init(base.join("store")).await;
    let world = base.join("world");
    std::fs::create_dir_all(&world).unwrap();
    let link = world.join(".sekai");

    let spellings = vec![
        world.join(".").join(".sekai"),
        world.join("..").join("world").join(".sekai"),
    ];
    #[cfg(unix)]
    let spellings = {
        let alias = base.join("alias");
        std::os::unix::fs::symlink(&world, &alias).unwrap();
        [spellings, vec![alias.join(".sekai")]].concat()
    };
    for spelling in &spellings {
        store
            .add_worktree(&link, on_branch("feature"))
            .await
            .unwrap();
        assert_eq!(
            store.remove_worktree(spelling).await.unwrap(),
            link_key(&link),
            "{}",
            spelling.display()
        );
        assert_eq!(
            store.worktrees().await.unwrap(),
            [main_worktree(base.join("store"))]
        );
    }
}

/// Every spelling of a linked worktree's store link opens that worktree:
/// relative, with `.` and `..` components, or through a symlinked folder.
/// Each commit lands on the linked worktree's branch.
#[tokio::test]
async fn a_link_opens_its_worktree_under_any_spelling() {
    let (base, _guard) = tempdir("worktree-link-opens");
    let store = init(base.join("store")).await;
    let world = base.join("world");
    std::fs::create_dir_all(&world).unwrap();
    store
        .add_worktree(world.join(".sekai"), on_branch("feature"))
        .await
        .unwrap();
    drop(store);

    let spellings = vec![
        world.join(".").join(".sekai"),
        world.join("..").join("world").join(".sekai"),
    ];
    #[cfg(unix)]
    let spellings = {
        let alias = base.join("alias");
        std::os::unix::fs::symlink(&world, &alias).unwrap();
        [spellings, vec![alias.join(".sekai")]].concat()
    };
    let mut parents = Vec::new();
    for (time, link) in (1_000..).zip(&spellings) {
        let mut store = LocalStore::open(link).await.unwrap();
        assert_eq!(
            store.meta().head().await.unwrap(),
            on_branch("feature"),
            "{}",
            link.display()
        );
        let commit = store
            .meta_mut()
            .apply_commit(time, &parents, &[])
            .await
            .unwrap();
        parents = vec![commit];
    }
    let store = LocalStore::open(base.join("store")).await.unwrap();
    let feature = sekai_util::Ref::branch(RefName::parse("feature").unwrap());
    let landed = store.meta().lookup_ref(&feature).await.unwrap().unwrap();
    assert_eq!(Some(landed.commit), parents.first().copied());
}

/// Every spelling of the store root opens the main worktree: with a
/// trailing separator, `.` and `..` components, or through a symlink. Each
/// lists it as the main worktree at the root it opened, refuses to remove
/// it, and lands its commit on the main worktree's branch.
#[tokio::test]
async fn the_root_opens_the_main_worktree_under_any_spelling() {
    let (base, _guard) = tempdir("worktree-root-spelling");
    let root = base.join("store");
    drop(init(&root).await);

    let spellings = vec![
        std::path::PathBuf::from(format!("{}{}", root.display(), std::path::MAIN_SEPARATOR)),
        root.join("."),
        root.join("..").join("store"),
    ];
    #[cfg(unix)]
    let spellings = {
        let alias = base.join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        [spellings, vec![alias]].concat()
    };
    let mut parents = Vec::new();
    for (time, location) in (1_000..).zip(&spellings) {
        let mut store = LocalStore::open(location).await.unwrap();
        assert_eq!(store.worktrees().await.unwrap(), [main_worktree(location)]);
        let err = store.remove_worktree(location).await.unwrap_err();
        assert!(err.to_string().contains("main worktree"), "got: {err}");
        assert_eq!(store.meta().head().await.unwrap(), on_main());
        let commit = store
            .meta_mut()
            .apply_commit(time, &parents, &[])
            .await
            .unwrap();
        parents = vec![commit];
    }
    let store = LocalStore::open(&root).await.unwrap();
    let main = sekai_util::Ref::branch(RefName::default_branch());
    let landed = store.meta().lookup_ref(&main).await.unwrap().unwrap();
    assert_eq!(Some(landed.commit), parents.first().copied());
}

/// A moved or copied store keeps its main worktree: the root still opens
/// it, commits land on it, and it lists at the new root.
#[tokio::test]
async fn a_moved_or_copied_store_keeps_its_main_worktree() {
    let (base, _guard) = tempdir("worktree-moved");
    let original = base.join("store");
    let mut store = init(&original).await;
    let first = store
        .meta_mut()
        .apply_commit(1_000, &[], &[])
        .await
        .unwrap();
    drop(store);

    let moved = base.join("moved");
    rename_once_released(&original, &moved).await;
    let copied = base.join("copied");
    copy_dir(&moved, &copied);

    for root in [moved, copied] {
        let mut store = LocalStore::open(&root).await.unwrap();
        assert_eq!(store.worktrees().await.unwrap(), [main_worktree(&root)]);
        assert_eq!(store.meta().head().await.unwrap(), on_main());
        store
            .meta_mut()
            .apply_commit(2_000, &[first], &[])
            .await
            .unwrap();
    }
}

/// Rename `from` to `to`, retrying while a dropped store still holds its
/// files: the SQLite connection closes on a background worker after the
/// drop, and Windows refuses to move a directory with a file open in it.
async fn rename_once_released(from: impl AsRef<Path>, to: impl AsRef<Path>) {
    let (from, to) = (from.as_ref(), to.as_ref());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match std::fs::rename(from, to) {
            Err(_) if std::time::Instant::now() < deadline => {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            renamed => return renamed.unwrap(),
        }
    }
}

/// Copy the directory tree at `from` to `to`.
fn copy_dir(from: impl AsRef<Path>, to: impl AsRef<Path>) {
    let to = to.as_ref();
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// A store location that is not valid UTF-8 fails loudly before any link
/// is written, never as a lossy path.
#[cfg(unix)]
#[tokio::test]
async fn add_worktree_refuses_a_non_utf8_link_path() {
    use std::os::unix::ffi::OsStringExt as _;

    let (base, _guard) = tempdir("worktree-non-utf8");
    let real = base.join("real-store");
    let store = init(&real).await;
    // No parent directory is created: the key check runs before any I/O,
    // and macOS filesystems refuse non-UTF-8 names outright.
    let world = base.join(std::ffi::OsString::from_vec(vec![0xff, 0xfe]));
    let link = world.join(".sekai");

    let err = store
        .add_worktree(&link, on_branch("feature"))
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::Backend {
                backend: "worktree",
                ..
            }
        ),
        "unexpected error: {err}"
    );
    assert!(!link.exists());
    assert_eq!(store.worktrees().await.unwrap(), [main_worktree(&real)]);
}

/// Removing a linked worktree deletes its store link and its row, and
/// returns the absolute key it was registered under. The world directory
/// it backs up is never touched: add did not materialize it, so remove
/// does not delete it.
#[tokio::test]
async fn remove_worktree_deletes_the_link_and_the_row() {
    let (base, _guard) = tempdir("worktree-remove");
    let real = base.join("real-store");
    let store = init(&real).await;

    let world = base.join("world");
    std::fs::create_dir_all(&world).unwrap();
    std::fs::write(world.join("level.dat"), "world data").unwrap();
    let link = world.join(".sekai");
    store
        .add_worktree(&link, on_branch("feature"))
        .await
        .unwrap();

    let removed = store.remove_worktree(&link).await.unwrap();
    assert_eq!(removed, link_key(&link));
    assert!(!link.exists());
    // The world the worktree backed up survives the removal.
    assert_eq!(
        std::fs::read_to_string(world.join("level.dat")).unwrap(),
        "world data"
    );
    assert_eq!(store.worktrees().await.unwrap(), [main_worktree(&real)]);
}

/// The store's own (main) worktree cannot be removed, as Git refuses its
/// main working tree; the refusal leaves every row and the store intact.
#[tokio::test]
async fn remove_worktree_refuses_the_main_worktree() {
    let (base, _guard) = tempdir("worktree-remove-main");
    let real = base.join("real-store");
    let store = init(&real).await;

    let err = store.remove_worktree(&real).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::Backend {
                backend: "worktree",
                ..
            }
        ),
        "unexpected error: {err}"
    );
    assert!(err.to_string().contains("main worktree"), "got: {err}");
    assert_eq!(store.worktrees().await.unwrap(), [main_worktree(&real)]);
}

/// An unregistered location is refused, as Git refuses a path that is not
/// a working tree; nothing is removed.
#[tokio::test]
async fn remove_worktree_refuses_an_unregistered_location() {
    let (base, _guard) = tempdir("worktree-remove-unknown");
    let real = base.join("real-store");
    let store = init(&real).await;

    let err = store.remove_worktree(base.join("nope")).await.unwrap_err();
    assert!(
        matches!(
            err,
            sekai_storage::StorageError::Backend {
                backend: "worktree",
                ..
            }
        ),
        "unexpected error: {err}"
    );
    assert!(err.to_string().contains("not a worktree"), "got: {err}");
    assert_eq!(store.worktrees().await.unwrap(), [main_worktree(&real)]);
}

/// A link that vanished is Git's missing-worktree case: the row is still
/// removed, so a stale registration can be cleaned up without `--force`.
#[tokio::test]
async fn remove_worktree_cleans_a_row_whose_link_vanished() {
    let (base, _guard) = tempdir("worktree-remove-missing");
    let real = base.join("real-store");
    let store = init(&real).await;

    let world = base.join("world");
    std::fs::create_dir_all(&world).unwrap();
    let link = world.join(".sekai");
    store
        .add_worktree(&link, on_branch("feature"))
        .await
        .unwrap();
    std::fs::remove_file(&link).unwrap();

    store.remove_worktree(&link).await.unwrap();
    assert_eq!(store.worktrees().await.unwrap(), [main_worktree(&real)]);
}

/// A removed world folder leaves a row that its registered spelling still
/// removes, even when that spelling ran through a symlink: the key
/// resolves as far as the path still exists.
#[cfg(unix)]
#[tokio::test]
async fn remove_worktree_cleans_a_row_whose_world_vanished() {
    let (base, _guard) = tempdir("worktree-remove-vanished");
    let real = base.join("real-store");
    let store = init(&real).await;
    let worlds = base.join("worlds");
    std::fs::create_dir_all(worlds.join("world")).unwrap();
    let alias = base.join("alias");
    std::os::unix::fs::symlink(&worlds, &alias).unwrap();
    let link = alias.join("world").join(".sekai");
    store
        .add_worktree(&link, on_branch("feature"))
        .await
        .unwrap();
    std::fs::remove_dir_all(worlds.join("world")).unwrap();

    store.remove_worktree(&link).await.unwrap();
    assert_eq!(store.worktrees().await.unwrap(), [main_worktree(&real)]);
}

/// The main worktree is refused under any spelling of the store root.
#[tokio::test]
async fn remove_worktree_refuses_the_main_worktree_under_any_spelling() {
    let (base, _guard) = tempdir("worktree-remove-main-spelling");
    let real = base.join("real-store");
    let store = init(&real).await;
    for spelling in [real.join("."), real.join("..").join("real-store")] {
        let err = store.remove_worktree(&spelling).await.unwrap_err();
        assert!(err.to_string().contains("main worktree"), "got: {err}");
    }
}
