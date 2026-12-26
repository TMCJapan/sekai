//! End-to-end push flows over local stores and a fake remote client.

mod fixtures;

use std::future::Future;
use std::sync::{Arc, Mutex};

use sekai_app::{
    CommitId, CommitOptions, PushOptions, Ref, RefName, RemoteClient, RemoteError, RemoteName,
    RemoteObject, RemotePushCommand, RemoteRef, RepoAddress, RepoRecord, RepoSummary,
    RepositoryCommit, RepositoryRef, Scope,
};
use sekai_util::RepoName;
use sekai_world_local::HostWorldTree;

type Instance = fixtures::Instance;

fn tempdir(name: &str) -> (std::path::PathBuf, tempfile::TempDir) {
    let guard = tempfile::Builder::new()
        .prefix(&format!("sekai-app-{name}-"))
        .tempdir()
        .unwrap();
    (guard.path().to_path_buf(), guard)
}

fn write_world(root: impl AsRef<std::path::Path>) -> std::path::PathBuf {
    let world_path = root.as_ref().join("world");
    let region = world_path.join("region/r.0.0.mca");
    let mut builder = sekai_anvil::RegionBuilder::new(0, 0, 0).unwrap();
    builder
        .stage_chunk(0, 0, &fixtures::chunk_nbt("push-owned"))
        .unwrap();
    std::fs::create_dir_all(region.parent().unwrap()).unwrap();
    std::fs::write(&region, builder.image().unwrap()).unwrap();
    world_path
}

#[derive(Default)]
struct Recorded {
    push_calls: Vec<(Vec<RemotePushCommand>, Vec<RemoteObject>)>,
}

struct FakeClient {
    advertised: Vec<RemoteRef>,
    recorded: Arc<Mutex<Recorded>>,
}

impl FakeClient {
    fn new(advertised: Vec<RemoteRef>) -> Self {
        Self {
            advertised,
            recorded: Arc::new(Mutex::new(Recorded::default())),
        }
    }
}

impl RemoteClient for FakeClient {
    fn list_refs(&self) -> impl Future<Output = Result<Vec<RemoteRef>, RemoteError>> + Send {
        std::future::ready(Ok(self.advertised.clone()))
    }

    fn get_commits(
        &self,
        _want: &[CommitId],
        _have: &[CommitId],
    ) -> impl Future<Output = Result<Vec<RemoteObject>, RemoteError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }

    fn push(
        &self,
        commands: &[RemotePushCommand],
        objects: Vec<RemoteObject>,
    ) -> impl Future<Output = Result<(), RemoteError>> + Send {
        self.recorded
            .lock()
            .unwrap()
            .push_calls
            .push((commands.to_vec(), objects));
        std::future::ready(Ok(()))
    }

    fn create_repo(
        &self,
        _address: &RepoAddress,
        _description: Option<&str>,
    ) -> impl Future<Output = Result<RepoRecord, RemoteError>> + Send {
        std::future::ready(Err(RemoteError::Local {
            message: String::from("unused"),
        }))
    }

    fn list_repos(
        &self,
        _organization: Option<&RepoName>,
        _limit: usize,
    ) -> impl Future<Output = Result<Vec<RepoSummary>, RemoteError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }

    fn list_repository_refs(
        &self,
    ) -> impl Future<Output = Result<Vec<RepositoryRef>, RemoteError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }

    fn list_repository_commits(
        &self,
        _revision: &str,
        _limit: usize,
    ) -> impl Future<Output = Result<Vec<RepositoryCommit>, RemoteError>> + Send {
        std::future::ready(Ok(Vec::new()))
    }
}

async fn init_store(root: impl AsRef<std::path::Path>) -> (Instance, CommitId) {
    let root = root.as_ref();
    let store = root.join("store");
    let mut instance = fixtures::init(&store).await.unwrap();
    let world_path = write_world(root);
    let mut world = HostWorldTree::new(&world_path).unwrap();
    let (report, _) = instance
        .world_mut(&mut world)
        .commit(CommitOptions::default(), Scope::World, &())
        .await
        .unwrap();
    (instance, report.commit)
}

#[tokio::test]
async fn tracking_refs_owned_by_a_longer_remote_name_are_not_treated_as_have() {
    let (root, _guard) = tempdir("push-owned-tracking");
    let (mut instance, commit) = init_store(&root).await;
    let repo = RepoAddress::parse("foo/bar").unwrap();
    let hub = instance
        .add_remote(
            RemoteName::parse("hub").unwrap(),
            repo.clone(),
            String::from("https://hub.example"),
        )
        .await
        .unwrap();
    instance
        .add_remote(
            RemoteName::parse("hub/main").unwrap(),
            repo,
            String::from("https://hub.example"),
        )
        .await
        .unwrap();
    instance
        .update_ref(
            &Ref::remote(RefName::parse("hub/main/feature").unwrap()),
            commit,
        )
        .await
        .unwrap();

    let client = FakeClient::new(Vec::new());
    let report = instance
        .push(&hub, &client, &PushOptions::default())
        .await
        .unwrap();
    assert_eq!(report.changes.len(), 1);
    assert_eq!(
        report.changes[0].destination,
        Ref::branch(RefName::parse("main").unwrap())
    );

    let objects = {
        let recorded = client.recorded.lock().unwrap();
        assert_eq!(recorded.push_calls.len(), 1);
        recorded.push_calls[0].1.clone()
    };
    assert!(
        objects
            .iter()
            .any(|object| matches!(object, RemoteObject::Commit(_))),
        "push must upload the commit owned by the other remote's tracking ref"
    );
    assert!(
        objects
            .iter()
            .any(|object| matches!(object, RemoteObject::Root { .. })),
        "push must upload the root tree not covered by another remote"
    );
    assert!(
        objects
            .iter()
            .any(|object| matches!(object, RemoteObject::Blob { .. })),
        "push must upload the blob not covered by another remote"
    );
}
