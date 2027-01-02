//! End-to-end switch flows over real world folders and local stores: the
//! world is rebuilt from the branch and HEAD follows, and every refusal
//! leaves both the world and HEAD as they were.

mod fixtures;

use fixtures::{Instance, chunk_nbt};

use sekai_app::{
    AppError, CommitId, CommitOptions, Head, HeadState, Lookup, Ref, RefName, Scope, SwitchOutcome,
};
use sekai_storage::{Repository as _, SekaiStore as _, StorageError};
use sekai_world_local::HostWorldTree;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A private temp dir, removed on drop, panics included.
fn tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("sekai-switch-")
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
    std::fs::create_dir_all(path.as_ref().parent().unwrap()).unwrap();
    std::fs::write(path, builder.image().unwrap()).unwrap();
}

/// Every region file under `world` with its chunk payloads, keyed by the
/// file's path relative to `world`: a rebuild rewrites the layout, so raw
/// bytes differ even when the content is the same.
fn world_content(world: impl AsRef<Path>) -> BTreeMap<PathBuf, BTreeMap<(i32, i32), Vec<u8>>> {
    let world = world.as_ref();
    let mut content = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(world.join("region")) else {
        return content;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        let (rx, rz) = sekai_anvil::parse_region_name(name).unwrap();
        let image =
            sekai_anvil::RegionImage::from_bytes(std::fs::read(&path).unwrap(), rx, rz).unwrap();
        let mut chunks = BTreeMap::new();
        image
            .visit_chunks(|chunk| {
                chunks.insert((chunk.x, chunk.z), chunk.payload.to_vec());
                true
            })
            .unwrap();
        content.insert(path.strip_prefix(world).unwrap().to_path_buf(), chunks);
    }
    content
}

fn name(raw: &str) -> RefName {
    RefName::parse(raw).unwrap()
}

async fn commit(instance: &mut Instance, world: &mut HostWorldTree) -> CommitId {
    instance
        .world_mut(world)
        .commit(CommitOptions::default(), Scope::World, &())
        .await
        .unwrap()
        .0
        .commit
}

/// Compare errors by message: `AppError` holds non-`PartialEq` sources.
fn assert_err<T: std::fmt::Debug>(result: Result<T, AppError>, expected: &AppError) {
    let err = result.unwrap_err();
    assert_eq!(err.to_string(), expected.to_string(), "{err:?}");
}

/// A store whose `main` holds `r.0.0` and `r.1.0` at its tip, and whose
/// `dev` stops at the first commit, which held `r.0.0` with other
/// content and no `r.1.0`.
struct Fixture {
    _root: tempfile::TempDir,
    world_path: PathBuf,
    world: HostWorldTree,
    instance: Instance,
    first: CommitId,
    tip: CommitId,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempdir();
        let world_path = root.path().join("world");
        let mut world = HostWorldTree::new(&world_path).unwrap();
        let mut instance = fixtures::init(root.path().join("store")).await.unwrap();
        let first_region = world_path.join("region/r.0.0.mca");
        write_region(&first_region, &[(0, 0, chunk_nbt("dev"))]);
        let first = commit(&mut instance, &mut world).await;
        instance
            .create_branch(name("dev"), None, false)
            .await
            .unwrap();
        write_region(&first_region, &[(0, 0, chunk_nbt("main"))]);
        write_region(
            world_path.join("region/r.1.0.mca"),
            &[(32, 0, chunk_nbt("main"))],
        );
        let tip = commit(&mut instance, &mut world).await;
        Self {
            _root: root,
            world_path,
            world,
            instance,
            first,
            tip,
        }
    }

    async fn switch(&mut self, raw: &str) -> Result<SwitchOutcome, AppError> {
        self.instance
            .world_mut(&mut self.world)
            .switch(name(raw), &())
            .await
    }

    fn content(&self) -> BTreeMap<PathBuf, BTreeMap<(i32, i32), Vec<u8>>> {
        world_content(&self.world_path)
    }
}

fn region(file: &str, chunks: &[((i32, i32), &str)]) -> (PathBuf, BTreeMap<(i32, i32), Vec<u8>>) {
    (
        Path::new("region").join(file),
        chunks
            .iter()
            .map(|(coord, marker)| (*coord, chunk_nbt(marker)))
            .collect(),
    )
}

#[tokio::test]
async fn a_switch_rebuilds_the_world_from_the_branch_and_moves_head() {
    let mut fx = Fixture::new().await;

    let SwitchOutcome::Switched { commit, report, .. } = fx.switch("dev").await.unwrap() else {
        panic!("dev is not HEAD's branch");
    };
    assert_eq!(commit, fx.first);
    assert_eq!(
        (
            report.files_written,
            report.files_deleted,
            report.chunks_restored
        ),
        (1, 1, 1)
    );
    assert_eq!(
        fx.content(),
        BTreeMap::from([region("r.0.0.mca", &[((0, 0), "dev")])])
    );
    assert_eq!(
        fx.instance.head().await.unwrap(),
        HeadState::Attached {
            branch: name("dev"),
            commit: fx.first
        }
    );

    // The next commit lands on `dev`; `main` stays at its tip.
    let next = commit_on(&mut fx).await;
    assert_eq!(fx.instance.commit_parents(next).await.unwrap(), [fx.first]);
    let main = sekai_app::Revision::parse("main").unwrap();
    assert_eq!(fx.instance.resolve_revision(&main).await.unwrap(), fx.tip);

    // And back.
    fx.switch("main").await.unwrap();
    assert_eq!(
        fx.content(),
        BTreeMap::from([
            region("r.0.0.mca", &[((0, 0), "main")]),
            region("r.1.0.mca", &[((32, 0), "main")]),
        ])
    );
    assert_eq!(fx.instance.current_commit_id().await.unwrap(), Some(fx.tip));
}

async fn commit_on(fx: &mut Fixture) -> CommitId {
    write_region(
        fx.world_path.join("region/r.0.0.mca"),
        &[(0, 0, chunk_nbt("dev-2"))],
    );
    commit(&mut fx.instance, &mut fx.world).await
}

#[tokio::test]
async fn switching_to_heads_branch_touches_nothing() {
    let mut fx = Fixture::new().await;
    write_region(
        fx.world_path.join("region/r.0.0.mca"),
        &[(0, 0, chunk_nbt("uncommitted"))],
    );
    let before = fx.content();

    let outcome = fx.switch("main").await.unwrap();
    assert!(
        matches!(outcome, SwitchOutcome::AlreadyOn { commit } if commit == Some(fx.tip)),
        "{outcome:?}"
    );
    assert_eq!(fx.content(), before);
}

#[tokio::test]
async fn a_refused_switch_touches_neither_the_world_nor_head() {
    let mut fx = Fixture::new().await;
    fx.instance
        .create_branch(name("held"), None, false)
        .await
        .unwrap();
    let root = fx.world_path.parent().unwrap().to_path_buf();
    for (label, head) in [("held", "held"), ("unborn", "unborn")] {
        fx.instance
            .store()
            .add_worktree(
                root.join(format!("{label}.sekai")),
                Head::Branch(name(head)),
            )
            .await
            .unwrap();
    }
    write_region(
        fx.world_path.join("region/r.0.0.mca"),
        &[(0, 0, chunk_nbt("uncommitted"))],
    );
    let before = fx.content();

    let missing = |raw: &str| AppError::NotFound {
        kind: Lookup::SwitchTarget,
        name: raw.to_owned(),
    };
    let elsewhere = AppError::Storage(StorageError::BranchCheckedOut {
        name: Ref::branch(name("held")),
    });
    // Another worktree's unborn branch has no ref: it does not exist yet.
    for (raw, expected) in [
        ("gone", missing("gone")),
        ("unborn", missing("unborn")),
        ("held", elsewhere),
    ] {
        assert_err(fx.switch(raw).await, &expected);
        assert_eq!(fx.content(), before, "{raw}");
        assert_eq!(
            fx.instance.head().await.unwrap(),
            HeadState::Attached {
                branch: name("main"),
                commit: fx.tip
            },
            "{raw}"
        );
    }
}

#[tokio::test]
async fn a_switch_from_an_unborn_head_leaves_no_trace_of_its_branch() {
    let Fixture {
        _root,
        world_path,
        mut world,
        instance,
        first,
        ..
    } = Fixture::new().await;
    let link = world_path.parent().unwrap().join("fresh.sekai");
    instance
        .store()
        .add_worktree(&link, Head::Branch(name("fresh")))
        .await
        .unwrap();
    // One instance owns a store at a time.
    drop(instance);
    let mut linked = fixtures::open(&link).await.unwrap();

    let outcome = linked
        .world_mut(&mut world)
        .switch(name("dev"), &())
        .await
        .unwrap();
    assert!(matches!(outcome, SwitchOutcome::Switched { commit, .. } if commit == first));
    assert_eq!(
        linked.head().await.unwrap(),
        HeadState::Attached {
            branch: name("dev"),
            commit: first
        }
    );
    let listed: Vec<RefName> = linked
        .list_branches()
        .await
        .unwrap()
        .into_iter()
        .map(|branch| branch.name)
        .collect();
    assert_eq!(listed, [name("dev"), name("main")]);
    assert_eq!(
        linked
            .store()
            .meta()
            .lookup_ref(&Ref::branch(name("fresh")))
            .await
            .unwrap(),
        None
    );
}
