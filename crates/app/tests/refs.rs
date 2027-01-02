//! End-to-end ref flows over local stores: HEAD, commits, and the
//! branch commands.

mod fixtures;

use fixtures::chunk_nbt;

use fixtures::Instance;
use sekai_app::{
    AppError, CommitId, CommitRef, DEFAULT_REF_NAME, Head, HeadState, ListedBranch, Lookup,
    NameKind, Ref, RefName, RefOperation, RenamedBranch, Revision, RevisionError, RevisionRange,
};
use sekai_storage::{MetaStore as _, Repository as _, ResolveError, SekaiStore as _, StorageError};
use sekai_world_local::HostWorldTree;
use std::path::{Path, PathBuf};

/// A private temp dir, removed on drop. Nothing is kept, so a panicking
/// test leaves nothing behind either.
fn tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("sekai-ref-")
        .tempdir()
        .unwrap()
}

fn write_region(path: impl AsRef<Path>, chunks: &[(i32, i32, Vec<u8>)]) {
    let name = path.as_ref().file_name().unwrap().to_str().unwrap();
    let (rx, rz) = sekai_anvil::parse_region_name(name).unwrap();
    let mut builder = sekai_anvil::RegionBuilder::new(rx, rz, 0).unwrap();
    for (x, z, payload) in chunks {
        builder.stage_chunk(*x, *z, payload).unwrap();
    }
    let image = builder.image().unwrap();
    std::fs::create_dir_all(path.as_ref().parent().unwrap()).unwrap();
    std::fs::write(path, image).unwrap();
}

async fn commit<S: sekai_app::SekaiStore>(
    instance: &mut sekai_app::SekaiInstance<
        S,
        impl sekai_platform::thread::ThreadRunner,
        impl sekai_platform::time::Clock,
    >,
    world_tree: &mut HostWorldTree,
) -> sekai_app::CommitReport {
    instance
        .world_mut(world_tree)
        .commit(
            sekai_app::CommitOptions::default(),
            sekai_app::Scope::World,
            &(),
        )
        .await
        .unwrap()
        .0
}

fn main_branch() -> RefName {
    RefName::parse(DEFAULT_REF_NAME).unwrap()
}

#[tokio::test]
async fn a_fresh_store_starts_unborn_on_main() {
    let root = tempdir();
    let store = root.path().join("store").to_string_lossy().into_owned();
    let instance = fixtures::init(&store).await.unwrap();

    assert_eq!(
        instance.head().await.unwrap(),
        HeadState::Unborn {
            branch: main_branch()
        }
    );
    assert_eq!(instance.current_commit_id().await.unwrap(), None);
    // Listed although unborn.
    assert_eq!(
        instance.list_branches().await.unwrap(),
        [ListedBranch {
            name: main_branch(),
            commit: None,
            head: true
        }]
    );
}

#[tokio::test]
async fn a_commit_lands_on_heads_branch() {
    let root = tempdir();
    let world_path = root.path().join("world");
    let mut world = HostWorldTree::new(&world_path).unwrap();
    let store = root.path().join("store").to_string_lossy().into_owned();
    write_region(
        world_path.join("region/r.0.0.mca"),
        &[(0, 0, chunk_nbt("marker-1"))],
    );

    let mut instance = fixtures::init(&store).await.unwrap();
    let first = commit(&mut instance, &mut world).await;

    assert_eq!(
        instance.head().await.unwrap(),
        HeadState::Attached {
            branch: main_branch(),
            commit: first.commit
        }
    );
    assert_eq!(
        instance.current_commit_id().await.unwrap(),
        Some(first.commit)
    );
    assert_eq!(
        instance.list_branches().await.unwrap(),
        [ListedBranch {
            name: main_branch(),
            commit: Some(first.commit),
            head: true
        }]
    );

    // A second commit continues it.
    let second = commit(&mut instance, &mut world).await;
    assert_eq!(
        instance.commit_parents(second.commit).await.unwrap(),
        vec![first.commit]
    );
}

#[tokio::test]
async fn each_worktree_commits_on_its_own_head() {
    let root = tempdir();
    let world_path = root.path().join("world");
    let mut world = HostWorldTree::new(&world_path).unwrap();
    let store = root.path().join("store");
    let link = root.path().join("linked.sekai");
    write_region(
        world_path.join("region/r.0.0.mca"),
        &[(0, 0, chunk_nbt("marker-1"))],
    );

    let first = {
        let mut instance = fixtures::init(&store).await.unwrap();
        let first = commit(&mut instance, &mut world).await.commit;
        let feature = Ref::branch(RefName::parse("feature").unwrap());
        instance
            .store_mut()
            .meta_mut()
            .create_ref(&feature, first)
            .await
            .unwrap();
        instance
            .store()
            .add_worktree(&link, Head::Branch(feature.name))
            .await
            .unwrap();
        first
    };

    // Opened through its link, the linked worktree commits on `feature`.
    write_region(
        world_path.join("region/r.0.0.mca"),
        &[(0, 0, chunk_nbt("marker-2"))],
    );
    let second = {
        let mut linked = fixtures::open(&link).await.unwrap();
        let second = commit(&mut linked, &mut world).await.commit;
        let listed: Vec<_> = linked
            .list_branches()
            .await
            .unwrap()
            .into_iter()
            .map(|listed| (listed.name.to_string(), listed.commit, listed.head))
            .collect();
        assert_eq!(
            listed,
            [
                ("feature".to_owned(), Some(second), true),
                ("main".to_owned(), Some(first), false),
            ]
        );
        second
    };
    assert_eq!(
        fixtures::open(&link)
            .await
            .unwrap()
            .commit_parents(second)
            .await
            .unwrap(),
        [first]
    );

    // The store's own worktree stayed on `main`.
    let own = fixtures::open(&store).await.unwrap();
    assert_eq!(own.current_commit_id().await.unwrap(), Some(first));
}

/// An unborn branch has no ref: only the worktree whose HEAD names it
/// lists it.
#[tokio::test]
async fn each_worktree_lists_only_its_own_unborn_branch() {
    let root = tempdir();
    let store = root.path().join("store");
    let link = root.path().join("linked.sekai");
    let feature = RefName::parse("feature").unwrap();
    fixtures::init(&store)
        .await
        .unwrap()
        .store()
        .add_worktree(&link, Head::Branch(feature.clone()))
        .await
        .unwrap();

    for (location, branch) in [(&store, main_branch()), (&link, feature)] {
        let instance = fixtures::open(location).await.unwrap();
        assert_eq!(
            instance.list_branches().await.unwrap(),
            [ListedBranch {
                name: branch,
                commit: None,
                head: true,
            }],
            "{}",
            location.display()
        );
    }
}

#[tokio::test]
async fn an_unregistered_location_has_no_head() {
    let root = tempdir();
    let store = root.path().join("store");
    drop(fixtures::init(&store).await.unwrap());
    // A store link written by hand, never registered as a worktree.
    let link = root.path().join("stray.sekai");
    std::fs::write(&link, format!("{}\n", store.display())).unwrap();

    let instance = fixtures::open(&link).await.unwrap();
    // Every way of reading HEAD fails alike.
    let errors = [
        instance.head().await.map(drop),
        instance.current_commit_id().await.map(drop),
        instance.resolve_revision(&Revision::head()).await.map(drop),
    ];
    for err in errors {
        assert!(matches!(
            err,
            Err(AppError::Storage(StorageError::UnknownWorktree { .. }))
        ));
    }
    // Commands that never read HEAD still work.
    assert_eq!(instance.list_commits().await.unwrap(), []);
}

fn name(raw: &str) -> RefName {
    RefName::parse(raw).unwrap()
}

fn branch(raw: &str) -> Ref {
    Ref::branch(name(raw))
}

fn revision(raw: &str) -> Result<Revision, RevisionError> {
    Revision::parse(raw)
}

/// Record a commit on HEAD; the snapshot does not matter to refs.
async fn commit_on_head(instance: &mut Instance, time: u64) -> CommitId {
    let parents: Vec<CommitId> = instance
        .current_commit_id()
        .await
        .unwrap()
        .into_iter()
        .collect();
    instance
        .store_mut()
        .meta_mut()
        .apply_commit_incremental(time, &parents, &[])
        .await
        .unwrap()
        .id
}

/// A store under `root` whose HEAD is on `main` at `tip`, whose parent
/// is `first`: `(instance, first, tip)`.
async fn store_with_history(root: impl AsRef<Path>) -> (Instance, CommitId, CommitId) {
    let mut instance = fixtures::init(root.as_ref().join("store")).await.unwrap();
    let first = commit_on_head(&mut instance, 1_000).await;
    let tip = commit_on_head(&mut instance, 2_000).await;
    (instance, first, tip)
}

async fn target(instance: &Instance, raw: &str) -> Option<CommitId> {
    instance
        .store()
        .meta()
        .lookup_ref(&branch(raw))
        .await
        .unwrap()
        .map(|record| record.commit)
}

/// The opened worktree's HEAD branch, refused by the app.
fn current_branch(op: RefOperation, raw: &str) -> AppError {
    AppError::CheckedOut {
        op,
        name: raw.to_owned(),
    }
}

/// Another worktree's HEAD branch, refused by the store.
fn checked_out_elsewhere(raw: &str) -> AppError {
    AppError::Storage(StorageError::BranchCheckedOut {
        name: Ref::branch(RefName::parse(raw).unwrap()),
    })
}

/// Compare errors by message: `AppError` holds non-`PartialEq` sources.
fn assert_err<T: std::fmt::Debug>(result: Result<T, AppError>, expected: &AppError) {
    let err = result.unwrap_err();
    assert_eq!(err.to_string(), expected.to_string(), "{err:?}");
}

#[tokio::test]
async fn a_branch_starts_at_head_or_at_a_revision() {
    let root = tempdir();
    let (mut instance, first, tip) = store_with_history(root.path()).await;

    let created = instance
        .create_branch(name("at-head"), None, false)
        .await
        .unwrap();
    assert_eq!(created, CommitRef::new(branch("at-head"), tip));
    let parent = revision("HEAD~1").unwrap();
    instance
        .create_branch(name("at-parent"), Some(&parent), false)
        .await
        .unwrap();
    assert_eq!(target(&instance, "at-parent").await, Some(first));

    // A name nests below an existing one.
    instance
        .create_branch(name("at-head/nested"), None, false)
        .await
        .unwrap();
    assert_eq!(target(&instance, "at-head/nested").await, Some(tip));
}

#[tokio::test]
async fn an_existing_name_needs_force_and_force_moves_it() {
    let root = tempdir();
    let (mut instance, first, tip) = store_with_history(root.path()).await;
    instance
        .create_branch(name("dev"), None, false)
        .await
        .unwrap();

    // The name is checked before the start point is resolved.
    let missing = revision("nope").unwrap();
    assert_err(
        instance
            .create_branch(name("dev"), Some(&missing), false)
            .await,
        &AppError::AlreadyExists {
            kind: NameKind::Branch,
            name: "dev".to_owned(),
        },
    );
    assert_eq!(target(&instance, "dev").await, Some(tip));

    let parent = revision("HEAD~1").unwrap();
    let moved = instance
        .create_branch(name("dev"), Some(&parent), true)
        .await
        .unwrap();
    assert_eq!(moved, CommitRef::new(branch("dev"), first));
    assert_eq!(target(&instance, "dev").await, Some(first));
    // `-f` on a new name creates it.
    let created = instance
        .create_branch(name("new"), None, true)
        .await
        .unwrap();
    assert_eq!(created, CommitRef::new(branch("new"), tip));
    assert_eq!(target(&instance, "new").await, Some(tip));
}

#[tokio::test]
async fn activating_an_existing_branch_at_another_commit_conflicts() {
    let root = tempdir();
    let (mut instance, first, tip) = store_with_history(root.path()).await;
    let parent = revision("HEAD~1").unwrap();
    instance
        .create_branch(name("dev"), Some(&parent), false)
        .await
        .unwrap();

    let err = instance
        .activate_branch(name("dev"), tip)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, AppError::BranchConflict { name, existing } if name == "dev" && *existing == first),
        "{err:?}"
    );
    assert_eq!(
        err.to_string(),
        format!("branch 'dev' already exists at commit {first}")
    );
}

#[tokio::test]
async fn an_unborn_head_has_no_start_point() {
    let root = tempdir();
    let mut instance = fixtures::init(root.path().join("store")).await.unwrap();
    let err = instance
        .create_branch(name("dev"), None, false)
        .await
        .unwrap_err();
    assert!(
        matches!(
            &err,
            AppError::Revision(ResolveError::UnbornHead { branch }) if *branch == name(DEFAULT_REF_NAME)
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn an_explicit_start_works_while_head_is_unborn() {
    let root = tempdir();
    let mut instance = fixtures::init(root.path().join("store")).await.unwrap();
    // A commit recorded without moving HEAD: main stays unborn.
    let commit = instance
        .store_mut()
        .meta_mut()
        .create_commit(1_000, &[])
        .await
        .unwrap();
    let start = revision(&commit.to_string()).unwrap();
    let created = instance
        .create_branch(name("dev"), Some(&start), false)
        .await
        .unwrap();
    assert_eq!(created, CommitRef::new(branch("dev"), commit));
    // The new branch did not move HEAD, which is still unborn.
    assert_eq!(instance.current_commit_id().await.unwrap(), None);
}

async fn history(instance: &Instance, raw: &str) -> Result<Vec<CommitId>, AppError> {
    let range = RevisionRange::parse(raw).unwrap();
    let commits = instance.commit_history(&range).await?;
    Ok(commits.iter().map(|commit| commit.id).collect())
}

#[tokio::test]
async fn history_follows_the_named_commit_only() {
    let root = tempdir();
    let (mut instance, first, tip) = store_with_history(root.path()).await;
    // A newer root no ref names: it is in the store but in no history.
    let stray = instance
        .store_mut()
        .meta_mut()
        .create_commit(3_000, &[])
        .await
        .unwrap();
    instance
        .create_branch(name("dev"), Some(&revision("HEAD~1").unwrap()), false)
        .await
        .unwrap();

    assert_eq!(history(&instance, "HEAD").await.unwrap(), [tip, first]);
    assert_eq!(history(&instance, "dev").await.unwrap(), [first]);
    assert_eq!(
        history(&instance, &stray.to_string()).await.unwrap(),
        [stray]
    );
}

#[tokio::test]
async fn a_range_takes_head_for_an_omitted_side() {
    let root = tempdir();
    let (mut instance, _, tip) = store_with_history(root.path()).await;
    instance
        .create_branch(name("dev"), Some(&revision("HEAD~1").unwrap()), false)
        .await
        .unwrap();

    assert_eq!(history(&instance, "dev..").await.unwrap(), [tip]);
    assert_eq!(history(&instance, "dev..HEAD").await.unwrap(), [tip]);
    assert_eq!(
        history(&instance, "..dev").await.unwrap(),
        [] as [CommitId; 0]
    );
    assert_eq!(history(&instance, "HEAD~1..main").await.unwrap(), [tip]);
    assert_eq!(history(&instance, "..").await.unwrap(), [] as [CommitId; 0]);
    assert_eq!(
        history(&instance, "nope..").await.unwrap_err().to_string(),
        "unknown ref: nope"
    );
}

#[tokio::test]
async fn an_unborn_head_has_no_history() {
    let root = tempdir();
    let mut instance = fixtures::init(root.path().join("store")).await.unwrap();
    let unborn = AppError::Revision(ResolveError::UnbornHead {
        branch: main_branch(),
    });
    assert_err(history(&instance, "HEAD").await, &unborn);

    // Either side of a range that reads HEAD fails the same way, even
    // when the other side names a commit.
    let commit = instance
        .store_mut()
        .meta_mut()
        .create_commit(1_000, &[])
        .await
        .unwrap();
    assert_err(history(&instance, &format!("{commit}..")).await, &unborn);
    assert_err(history(&instance, &format!("..{commit}")).await, &unborn);
}

/// Register a linked worktree at `<root>/<label>.sekai` whose HEAD is `head`.
async fn add_worktree(
    instance: &Instance,
    root: impl AsRef<Path>,
    label: &str,
    head: Head,
) -> PathBuf {
    let link = root.as_ref().join(format!("{label}.sekai"));
    instance.store().add_worktree(&link, head).await.unwrap();
    link
}

#[tokio::test]
async fn a_checked_out_branch_is_never_created_or_forced() {
    let root = tempdir();
    let (mut instance, _, tip) = store_with_history(root.path()).await;
    instance
        .create_branch(name("side"), None, false)
        .await
        .unwrap();
    add_worktree(&instance, root.path(), "side", Head::Branch(name("side"))).await;
    let link = add_worktree(&instance, root.path(), "held", Head::Branch(name("held"))).await;
    let parent = revision("HEAD~1").unwrap();

    // Without `-f`, a taken name is taken, whoever holds it.
    for raw in ["main", "side"] {
        assert_err(
            instance.create_branch(name(raw), None, false).await,
            &AppError::AlreadyExists {
                kind: NameKind::Branch,
                name: raw.to_owned(),
            },
        );
    }
    // `-f` is refused even onto the commit the branch already names.
    for start in [None, Some(&parent)] {
        assert_err(
            instance.create_branch(name("main"), start, true).await,
            &current_branch(RefOperation::ForceUpdate, "main"),
        );
    }
    assert_err(
        instance.create_branch(name("side"), None, true).await,
        &checked_out_elsewhere("side"),
    );
    // The start point is not resolved before another worktree's refusal.
    let missing = revision("nope").unwrap();
    assert_err(
        instance
            .create_branch(name("side"), Some(&missing), true)
            .await,
        &checked_out_elsewhere("side"),
    );
    // The unborn branch another worktree's HEAD names.
    for force in [false, true] {
        assert_err(
            instance.create_branch(name("held"), None, force).await,
            &checked_out_elsewhere("held"),
        );
    }
    assert_eq!(
        (
            target(&instance, "main").await,
            target(&instance, "side").await,
            target(&instance, "held").await
        ),
        (Some(tip), Some(tip), None)
    );

    // The unborn branch this worktree's HEAD names.
    drop(instance);
    let mut linked = fixtures::open(&link).await.unwrap();
    let main = revision("main").unwrap();
    assert_err(
        linked.create_branch(name("held"), Some(&main), false).await,
        &current_branch(RefOperation::Create, "held"),
    );
    assert_eq!(target(&linked, "held").await, None);
}

async fn delete(instance: &mut Instance, raw: &str, force: bool) -> Result<CommitRef, AppError> {
    instance.delete_branch(name(raw), force).await
}

#[tokio::test]
async fn delete_returns_the_branch_with_its_commit() {
    let root = tempdir();
    let (mut instance, first, tip) = store_with_history(root.path()).await;
    instance
        .create_branch(name("dev"), None, false)
        .await
        .unwrap();

    assert_eq!(
        delete(&mut instance, "dev", false).await.unwrap(),
        CommitRef::new(branch("dev"), tip)
    );
    assert_eq!(target(&instance, "dev").await, None);
    for raw in ["dev", "missing"] {
        assert_err(
            delete(&mut instance, raw, false).await,
            &AppError::NotFound {
                kind: Lookup::Branch,
                name: raw.to_owned(),
            },
        );
    }

    // An ancestor of HEAD is merged too.
    let parent = revision("HEAD~1").unwrap();
    instance
        .create_branch(name("old"), Some(&parent), false)
        .await
        .unwrap();
    assert_eq!(
        delete(&mut instance, "old", false).await.unwrap(),
        CommitRef::new(branch("old"), first)
    );
}

#[tokio::test]
async fn only_force_deletes_a_branch_heads_history_does_not_hold() {
    let root = tempdir();
    let (mut instance, first, _) = store_with_history(root.path()).await;
    let fork = instance
        .store_mut()
        .meta_mut()
        .create_commit(3_000, &[first])
        .await
        .unwrap();
    let at_fork = revision(&fork.to_string()).unwrap();
    instance
        .create_branch(name("topic"), Some(&at_fork), false)
        .await
        .unwrap();

    assert_err(
        delete(&mut instance, "topic", false).await,
        &AppError::NotMerged {
            name: "topic".to_owned(),
        },
    );
    assert_eq!(target(&instance, "topic").await, Some(fork));
    assert_eq!(
        delete(&mut instance, "topic", true).await.unwrap(),
        CommitRef::new(branch("topic"), fork)
    );
}

#[tokio::test]
async fn a_checked_out_branch_is_refused_before_the_merge_check() {
    let root = tempdir();
    let (mut instance, first, _) = store_with_history(root.path()).await;
    let fork = instance
        .store_mut()
        .meta_mut()
        .create_commit(3_000, &[first])
        .await
        .unwrap();
    let at_fork = revision(&fork.to_string()).unwrap();
    instance
        .create_branch(name("topic"), Some(&at_fork), false)
        .await
        .unwrap();
    add_worktree(&instance, root.path(), "topic", Head::Branch(name("topic"))).await;

    for force in [false, true] {
        assert_err(
            delete(&mut instance, "topic", force).await,
            &checked_out_elsewhere("topic"),
        );
        assert_eq!(target(&instance, "topic").await, Some(fork));
    }
}

#[tokio::test]
async fn a_checked_out_branch_is_never_deleted() {
    let root = tempdir();
    let (mut instance, _, tip) = store_with_history(root.path()).await;
    instance
        .create_branch(name("side"), None, false)
        .await
        .unwrap();
    add_worktree(&instance, root.path(), "side", Head::Branch(name("side"))).await;
    add_worktree(&instance, root.path(), "held", Head::Branch(name("held"))).await;

    for force in [false, true] {
        for (raw, expected, commit) in [
            (
                "main",
                current_branch(RefOperation::Delete, "main"),
                Some(tip),
            ),
            ("side", checked_out_elsewhere("side"), Some(tip)),
            // Another worktree's unborn branch has no ref to look up.
            ("held", checked_out_elsewhere("held"), None),
        ] {
            assert_err(delete(&mut instance, raw, force).await, &expected);
            assert_eq!(target(&instance, raw).await, commit);
        }
    }

    // HEAD's branch is refused before the lookup, unborn too.
    let mut fresh = fixtures::init(root.path().join("fresh")).await.unwrap();
    assert_err(
        delete(&mut fresh, DEFAULT_REF_NAME, true).await,
        &current_branch(RefOperation::Delete, DEFAULT_REF_NAME),
    );
}

#[tokio::test]
async fn an_unborn_head_merges_nothing() {
    let root = tempdir();
    let (mut instance, _, tip) = store_with_history(root.path()).await;
    instance
        .create_branch(name("dev"), None, false)
        .await
        .unwrap();
    let link = add_worktree(&instance, root.path(), "fresh", Head::Branch(name("fresh"))).await;
    drop(instance);

    let mut linked = fixtures::open(&link).await.unwrap();
    assert_err(
        delete(&mut linked, "dev", false).await,
        &AppError::NotMerged {
            name: "dev".to_owned(),
        },
    );
    assert_eq!(target(&linked, "dev").await, Some(tip));
    assert_eq!(
        delete(&mut linked, "dev", true).await.unwrap(),
        CommitRef::new(branch("dev"), tip)
    );
}

async fn rename(
    instance: &mut Instance,
    old: Option<&str>,
    new: &str,
    force: bool,
) -> Result<RenamedBranch, AppError> {
    instance
        .rename_branch(old.map(name), name(new), force)
        .await
}

fn renamed(old: &str, new: &str, commit: Option<CommitId>) -> RenamedBranch {
    RenamedBranch {
        old: name(old),
        new: name(new),
        commit,
    }
}

#[tokio::test]
async fn renaming_heads_branch_moves_head_and_the_next_commit() {
    let root = tempdir();
    let (mut instance, _, tip) = store_with_history(root.path()).await;

    assert_eq!(
        rename(&mut instance, None, "trunk", false).await.unwrap(),
        renamed("main", "trunk", Some(tip))
    );
    assert_eq!(
        instance.head().await.unwrap(),
        HeadState::Attached {
            branch: name("trunk"),
            commit: tip
        }
    );
    let next = commit_on_head(&mut instance, 3_000).await;
    assert_eq!(
        (
            target(&instance, "trunk").await,
            target(&instance, "main").await
        ),
        (Some(next), None)
    );
}

#[tokio::test]
async fn only_force_renames_over_an_existing_branch() {
    let root = tempdir();
    let (mut instance, first, tip) = store_with_history(root.path()).await;
    let parent = revision("HEAD~1").unwrap();
    instance
        .create_branch(name("dev"), Some(&parent), false)
        .await
        .unwrap();
    instance
        .create_branch(name("taken"), None, false)
        .await
        .unwrap();

    assert_err(
        rename(&mut instance, Some("dev"), "taken", false).await,
        &AppError::AlreadyExists {
            kind: NameKind::Branch,
            name: "taken".to_owned(),
        },
    );
    assert_eq!(target(&instance, "taken").await, Some(tip));
    assert_eq!(
        rename(&mut instance, Some("dev"), "taken", true)
            .await
            .unwrap(),
        renamed("dev", "taken", Some(first))
    );
    assert_eq!(
        (
            target(&instance, "taken").await,
            target(&instance, "dev").await
        ),
        (Some(first), None)
    );
}

#[tokio::test]
async fn a_rename_never_lands_on_a_checked_out_branch() {
    let root = tempdir();
    let (mut instance, _, tip) = store_with_history(root.path()).await;
    for raw in ["dev", "side"] {
        instance
            .create_branch(name(raw), None, false)
            .await
            .unwrap();
    }
    add_worktree(&instance, root.path(), "side", Head::Branch(name("side"))).await;
    add_worktree(&instance, root.path(), "held", Head::Branch(name("held"))).await;

    for (new, expected) in [
        ("main", current_branch(RefOperation::ForceUpdate, "main")),
        ("side", checked_out_elsewhere("side")),
        ("held", checked_out_elsewhere("held")),
    ] {
        assert_err(
            rename(&mut instance, Some("dev"), new, true).await,
            &expected,
        );
    }
    assert_eq!(target(&instance, "dev").await, Some(tip));
}

#[tokio::test]
async fn an_unborn_branch_renames_its_heads_but_never_over_a_branch() {
    let root = tempdir();
    let (mut instance, _, tip) = store_with_history(root.path()).await;
    instance
        .create_branch(name("dev"), None, false)
        .await
        .unwrap();
    let link = add_worktree(&instance, root.path(), "fresh", Head::Branch(name("fresh"))).await;
    drop(instance);
    let mut linked = fixtures::open(&link).await.unwrap();

    // Its HEADs would land on `dev`'s commit with no checkout.
    for force in [false, true] {
        assert_err(
            rename(&mut linked, None, "dev", force).await,
            &AppError::AlreadyExists {
                kind: NameKind::Branch,
                name: "dev".to_owned(),
            },
        );
    }
    assert_eq!(target(&linked, "dev").await, Some(tip));
    assert_err(
        rename(&mut linked, Some("dev"), "fresh", false).await,
        &current_branch(RefOperation::Create, "fresh"),
    );

    assert_eq!(
        rename(&mut linked, None, "trunk", false).await.unwrap(),
        renamed("fresh", "trunk", None)
    );
    assert_eq!(
        linked.head().await.unwrap(),
        HeadState::Unborn {
            branch: name("trunk")
        }
    );
    assert_eq!(target(&linked, "trunk").await, None);
}

#[tokio::test]
async fn a_rename_needs_an_existing_branch() {
    let root = tempdir();
    let (mut instance, _, tip) = store_with_history(root.path()).await;
    instance
        .create_branch(name("taken"), None, false)
        .await
        .unwrap();

    // A missing `old` is reported before anything about `new`: taken,
    // or held by HEAD past `force`.
    for (new, force) in [
        ("x", false),
        ("missing", false),
        ("taken", false),
        ("main", true),
    ] {
        assert_err(
            rename(&mut instance, Some("missing"), new, force).await,
            &AppError::NotFound {
                kind: Lookup::Branch,
                name: "missing".to_owned(),
            },
        );
    }
    // Onto itself changes nothing, HEAD's branch included.
    assert_eq!(
        rename(&mut instance, Some("main"), "main", false)
            .await
            .unwrap(),
        renamed("main", "main", Some(tip))
    );

    // A detached HEAD has no branch to default to.
    let link = add_worktree(&instance, root.path(), "detached", Head::Detached(tip)).await;
    drop(instance);
    let mut detached = fixtures::open(&link).await.unwrap();
    assert_err(
        rename(&mut detached, None, "x", false).await,
        &AppError::NoCurrentBranch,
    );
}

fn tag(raw: &str) -> Ref {
    Ref::tag(name(raw))
}

async fn create_tag(
    instance: &mut Instance,
    raw: &str,
    target: Option<&str>,
    force: bool,
) -> Result<CommitRef, AppError> {
    let target = target.map(|raw| revision(raw).unwrap());
    instance.create_tag(name(raw), target.as_ref(), force).await
}

#[tokio::test]
async fn tags_list_in_refname_order_beside_branches_of_their_name() {
    let root = tempdir();
    let (mut instance, first, tip) = store_with_history(root.path()).await;

    assert_eq!(
        create_tag(&mut instance, "v2", None, false).await.unwrap(),
        CommitRef::new(tag("v2"), tip)
    );
    create_tag(&mut instance, "v1", Some("HEAD~1"), false)
        .await
        .unwrap();
    // HEAD's branch name is free for a tag: no HEAD names a tag.
    create_tag(&mut instance, DEFAULT_REF_NAME, Some("HEAD~1"), false)
        .await
        .unwrap();

    assert_eq!(
        instance.list_tags().await.unwrap(),
        [
            CommitRef::new(tag(DEFAULT_REF_NAME), first),
            CommitRef::new(tag("v1"), first),
            CommitRef::new(tag("v2"), tip),
        ]
    );
    assert_eq!(
        instance.list_branches().await.unwrap(),
        [ListedBranch {
            name: main_branch(),
            commit: Some(tip),
            head: true
        }]
    );
}

#[tokio::test]
async fn an_existing_tag_needs_force_once_its_target_resolves() {
    let root = tempdir();
    let (mut instance, first, tip) = store_with_history(root.path()).await;
    create_tag(&mut instance, "v1", None, false).await.unwrap();

    // Unlike a branch, the target resolves before the name is checked,
    // as in Git.
    assert_err(
        create_tag(&mut instance, "v1", Some("nope"), false).await,
        &AppError::Revision(ResolveError::UnknownRef { name: name("nope") }),
    );
    assert_err(
        create_tag(&mut instance, "v1", Some("HEAD~1"), false).await,
        &AppError::AlreadyExists {
            kind: NameKind::Tag,
            name: "v1".to_owned(),
        },
    );
    assert_eq!(
        instance.list_tags().await.unwrap(),
        [CommitRef::new(tag("v1"), tip)]
    );

    assert_eq!(
        create_tag(&mut instance, "v1", Some("HEAD~1"), true)
            .await
            .unwrap(),
        CommitRef::new(tag("v1"), first)
    );
    assert_eq!(
        create_tag(&mut instance, "v2", None, true).await.unwrap(),
        CommitRef::new(tag("v2"), tip)
    );
}

#[tokio::test]
async fn an_unborn_head_needs_an_explicit_tag_target() {
    let root = tempdir();
    let mut instance = fixtures::init(root.path().join("store")).await.unwrap();
    assert_err(
        create_tag(&mut instance, "v1", None, false).await,
        &AppError::Revision(ResolveError::UnbornHead {
            branch: main_branch(),
        }),
    );

    // A commit recorded without moving HEAD: main stays unborn.
    let commit = instance
        .store_mut()
        .meta_mut()
        .create_commit(1_000, &[])
        .await
        .unwrap();
    let target = commit.to_string();
    assert_eq!(
        create_tag(&mut instance, DEFAULT_REF_NAME, Some(&target), false)
            .await
            .unwrap(),
        CommitRef::new(tag(DEFAULT_REF_NAME), commit)
    );
    assert_eq!(
        instance.head().await.unwrap(),
        HeadState::Unborn {
            branch: main_branch()
        }
    );
}

#[tokio::test]
async fn delete_tag_returns_the_tag_and_leaves_its_branch_namesake() {
    let root = tempdir();
    let (mut instance, first, tip) = store_with_history(root.path()).await;
    create_tag(&mut instance, DEFAULT_REF_NAME, Some("HEAD~1"), false)
        .await
        .unwrap();

    assert_eq!(
        instance.delete_tag(main_branch()).await.unwrap(),
        CommitRef::new(tag(DEFAULT_REF_NAME), first)
    );
    assert_eq!(instance.list_tags().await.unwrap(), []);
    assert_eq!(target(&instance, DEFAULT_REF_NAME).await, Some(tip));
    for raw in [DEFAULT_REF_NAME, "missing"] {
        assert_err(
            instance.delete_tag(name(raw)).await,
            &AppError::NotFound {
                kind: Lookup::Tag,
                name: raw.to_owned(),
            },
        );
    }
}
