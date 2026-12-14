//! End-to-end remote flows over local stores.

use sekai_app::{AppError, NameKind, RemoteName, RepoAddress, SekaiInstance};
use sekai_storage_local::LocalStore;

type Instance = SekaiInstance<LocalStore>;

fn tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("sekai-remote-")
        .tempdir()
        .unwrap()
}

fn name(raw: &str) -> RemoteName {
    RemoteName::parse(raw).unwrap()
}

fn repo(raw: &str) -> RepoAddress {
    RepoAddress::parse(raw).unwrap()
}

#[tokio::test]
async fn a_remote_is_added_listed_and_survives_reopening() {
    let root = tempdir();
    let store = root.path().join("store");
    let mut instance = Instance::init(&store).await.unwrap();
    assert_eq!(instance.list_remotes().await.unwrap(), Vec::new());

    let origin = instance
        .add_remote(
            name("origin"),
            repo("foo/bar"),
            "https://example.com".to_owned(),
        )
        .await
        .unwrap();
    assert_eq!(origin.name, name("origin"));
    assert_eq!(origin.repo, repo("foo/bar"));
    assert_eq!(origin.base_uri, "https://example.com");

    let hub = instance
        .add_remote(
            name("Hub/main"),
            repo("other/repo"),
            "https://hub.example".to_owned(),
        )
        .await
        .unwrap();
    assert_eq!(
        instance.list_remotes().await.unwrap(),
        [hub.clone(), origin.clone()],
        "byte-wise name order"
    );

    drop(instance);
    let instance = Instance::open(&store).await.unwrap();
    assert_eq!(instance.list_remotes().await.unwrap(), [hub, origin]);
}

#[tokio::test]
async fn adding_the_same_name_twice_is_refused() {
    let root = tempdir();
    let mut instance = Instance::init(root.path().join("store")).await.unwrap();
    let name = name("origin");
    instance
        .add_remote(
            name.clone(),
            repo("foo/bar"),
            "https://example.com".to_owned(),
        )
        .await
        .unwrap();

    let err = instance
        .add_remote(
            name.clone(),
            repo("other/repo"),
            "https://other.example".to_owned(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, AppError::AlreadyExists { kind: NameKind::Remote, name: refused } if refused == "origin")
    );
    assert_eq!(
        instance.list_remotes().await.unwrap()[0].repo,
        repo("foo/bar"),
        "the refused add changed nothing"
    );
}
