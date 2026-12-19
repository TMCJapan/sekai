//! `cache clean` driven through the CLI over a local store: the wipe is
//! wired to the store, idempotent, and leaves commits working (the cache
//! is derived state, so cleaning costs performance only).

mod common;

use common::chunk_nbt;

use clap::Parser as _;
use sekai_app::SekaiInstance;
use sekai_cli::cli::{CacheCommand, Cli, Command};
use sekai_storage_local::LocalStore;

/// A temp dir whose name starts with the calling test's name (tempfile
/// appends a random suffix), removed when its guard is dropped.
fn tempdir(name: &str) -> (std::path::PathBuf, tempfile::TempDir) {
    let guard = tempfile::Builder::new()
        .prefix(&format!("sekai-cli-{name}-"))
        .tempdir()
        .unwrap();
    (guard.path().to_path_buf(), guard)
}

async fn run(args: &[&str]) -> anyhow::Result<()> {
    let cli = Cli::try_parse_from(args).expect("valid invocation");
    sekai_cli::commands::run(&cli).await
}

/// Write one region image holding a single chunk through the real builder.
fn write_region(path: impl AsRef<std::path::Path>) {
    let path = path.as_ref();
    let mut builder = sekai_anvil::RegionBuilder::new(0, 0, 0).unwrap();
    builder.stage_chunk(0, 0, &chunk_nbt("marker-1")).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, builder.image().unwrap()).unwrap();
}

#[tokio::test]
async fn cache_clean_wipes_the_store_cache_and_commits_keep_working() {
    let (root, _guard) = tempdir("cache-clean");
    let world = root.join("world");
    write_region(world.join("region/r.0.0.mca"));
    let store = root.join("store");
    let store = store.to_str().expect("temporary store path is UTF-8");
    let world = world.to_str().expect("temporary world path is UTF-8");

    run(&["sekai", "--store", store, "init"])
        .await
        .expect("init creates the store");
    // An empty cache cleans to zero, in both output modes.
    run(&["sekai", "--store", store, "cache", "clean"])
        .await
        .expect("clean of an empty cache");
    run(&["sekai", "--store", store, "cache", "clean", "--json"])
        .await
        .expect("clean of an empty cache, JSON mode");

    run(&["sekai", "--store", store, "commit", world])
        .await
        .expect("commit records the region");
    // The commit populated one entry: an app-level wipe proves it.
    let mut instance = SekaiInstance::<LocalStore>::open(store).await.unwrap();
    assert_eq!(instance.clean_cache().await.unwrap(), 1);
    drop(instance);

    // Repopulate, then wipe through the CLI: the follow-up app-level wipe
    // finds nothing left, so the CLI run removed the entry itself.
    run(&["sekai", "--store", store, "commit", world])
        .await
        .expect("commit rebuilds the wiped entry");
    run(&["sekai", "--store", store, "cache", "clean"])
        .await
        .expect("cache clean");
    let mut instance = SekaiInstance::<LocalStore>::open(store).await.unwrap();
    assert_eq!(instance.clean_cache().await.unwrap(), 0);
    drop(instance);

    // Cleaning never changes behavior: the same world still commits.
    run(&["sekai", "--store", store, "commit", world])
        .await
        .expect("commit after clean");
    run(&["sekai", "--store", store, "status", world])
        .await
        .expect("status after clean");
}

#[tokio::test]
async fn cache_clean_on_a_missing_store_fails() {
    let (root, _guard) = tempdir("cache-clean-missing");
    let store = root.join("store");
    let store = store.to_str().expect("temporary store path is UTF-8");
    let err = run(&["sekai", "--store", store, "cache", "clean"])
        .await
        .expect_err("a missing store must fail");
    assert!(
        err.chain()
            .any(|cause| cause.to_string().contains("no store at")),
        "failed for the wrong reason: {err:?}"
    );
    assert!(
        !root.join("store").exists(),
        "clean must not create a store"
    );
}

#[tokio::test]
async fn cache_update_populates_the_cache_without_a_commit() {
    let (root, _guard) = tempdir("cache-update");
    let world = root.join("world");
    write_region(world.join("region/r.0.0.mca"));
    let store = root.join("store");
    let store = store.to_str().expect("temporary store path is UTF-8");
    let world = world.to_str().expect("temporary world path is UTF-8");

    run(&["sekai", "--store", store, "init"])
        .await
        .expect("init creates the store");
    // Two runs (human and JSON) populate one entry idempotently.
    run(&[
        "sekai", "--store", store, "cache", "update", "--world", world,
    ])
    .await
    .expect("cache update");
    run(&[
        "sekai", "--store", store, "cache", "update", "--world", world, "--json",
    ])
    .await
    .expect("cache update, JSON mode");

    // One cache entry, but no commit was recorded.
    let mut instance = SekaiInstance::<LocalStore>::open(store).await.unwrap();
    assert_eq!(instance.list_commits().await.unwrap(), []);
    assert_eq!(instance.clean_cache().await.unwrap(), 1);
    drop(instance);

    // The world still commits cleanly afterwards.
    run(&["sekai", "--store", store, "commit", world])
        .await
        .expect("commit after cache update");
}

#[tokio::test]
async fn commit_no_cache_records_history_but_leaves_the_cache_empty() {
    let (root, _guard) = tempdir("commit-no-cache");
    let world = root.join("world");
    write_region(world.join("region/r.0.0.mca"));
    let store = root.join("store");
    let store = store.to_str().expect("temporary store path is UTF-8");
    let world = world.to_str().expect("temporary world path is UTF-8");

    run(&["sekai", "--store", store, "init"])
        .await
        .expect("init creates the store");

    // `--no-cache` records the commit but skips the update pass, so the
    // cache stays empty even though the region was ingested.
    run(&["sekai", "--store", store, "commit", world, "--no-cache"])
        .await
        .expect("commit --no-cache records the region");
    let mut instance = SekaiInstance::<LocalStore>::open(store).await.unwrap();
    assert_eq!(instance.list_commits().await.unwrap().len(), 1);
    assert_eq!(instance.clean_cache().await.unwrap(), 0);
    drop(instance);

    // A normal commit afterwards still warms the cache.
    run(&["sekai", "--store", store, "commit", world])
        .await
        .expect("commit warms the cache");
    let mut instance = SekaiInstance::<LocalStore>::open(store).await.unwrap();
    assert_eq!(instance.clean_cache().await.unwrap(), 1);
    drop(instance);
}

#[tokio::test]
async fn cache_update_on_a_missing_store_fails() {
    let (root, _guard) = tempdir("cache-update-missing");
    let store = root.join("store");
    let store = store.to_str().expect("temporary store path is UTF-8");
    let err = run(&["sekai", "--store", store, "cache", "update", "--world", "."])
        .await
        .expect_err("a missing store must fail");
    assert!(
        err.chain()
            .any(|cause| cause.to_string().contains("no store at")),
        "failed for the wrong reason: {err:?}"
    );
    assert!(
        !root.join("store").exists(),
        "update must not create a store"
    );
}

#[test]
fn cache_update_world_defaults_to_the_current_directory() {
    let cli = Cli::try_parse_from(["sekai", "cache", "update"]).expect("valid invocation");
    match cli.command {
        Command::Cache {
            action: CacheCommand::Update { world, .. },
        } => assert_eq!(world, std::path::PathBuf::from(".")),
        other => panic!("expected cache update, got {other:?}"),
    }
}
