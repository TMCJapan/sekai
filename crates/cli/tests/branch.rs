//! `sekai branch` run as a process over a local store, so stdout and the
//! exit code are what a script sees.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sekai_app::SekaiStoreOpener as _;
use sekai_storage_local::LocalStore;
use sekai_util::{RefName, worktree::Head};

/// A temp dir whose name starts with the calling test's name (tempfile
/// appends a random suffix), removed when its guard is dropped.
fn tempdir(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("sekai-cli-{name}-"))
        .tempdir()
        .unwrap()
}

fn sekai(store: impl AsRef<Path>, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sekai"))
        .arg("--store")
        .arg(store.as_ref())
        .args(["--color", "never"])
        .args(args)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> &str {
    assert!(
        output.status.success(),
        "sekai failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::str::from_utf8(&output.stdout).unwrap()
}

fn init(root: impl AsRef<Path>) -> PathBuf {
    let store = root.as_ref().join("store");
    stdout(&sekai(&store, &["init"]));
    store
}

#[test]
fn lists_the_unborn_branch_of_a_fresh_store() {
    let root = tempdir("branch-fresh");
    let store = init(root.path());

    assert_eq!(stdout(&sekai(&store, &["branch"])), "* main\n");
    assert_eq!(
        stdout(&sekai(&store, &["branch", "--json"])),
        "{\"command\":\"branch\",\"status\":\"ok\",\"result\":[{\"name\":\"refs/heads/main\",\"commit\":null,\"head\":true}]}\n"
    );
}

#[test]
fn lists_the_branch_a_commit_moved() {
    let root = tempdir("branch-born");
    let store = init(root.path());
    let world = root.path().join("world");
    std::fs::create_dir_all(&world).unwrap();
    stdout(&sekai(&store, &["commit", world.to_str().unwrap()]));
    let log: serde_json::Value =
        serde_json::from_str(stdout(&sekai(&store, &["log", "--json"]))).unwrap();
    let commit = &log["result"][0]["id"];

    let listed: serde_json::Value =
        serde_json::from_str(stdout(&sekai(&store, &["branch", "--json"]))).unwrap();
    assert_eq!(
        listed["result"],
        serde_json::json!([{"name": "refs/heads/main", "commit": commit, "head": true}])
    );
}

#[test]
fn a_missing_store_fails_with_an_error_envelope() {
    let root = tempdir("branch-missing");
    let output = sekai(root.path().join("absent"), &["branch", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["command"], "branch");
    assert_eq!(envelope["status"], "error");
}

/// Record one commit and return its ID.
fn first_commit(store: impl AsRef<Path>, root: impl AsRef<Path>) -> String {
    let store = store.as_ref();
    let world = root.as_ref().join("world");
    std::fs::create_dir_all(&world).unwrap();
    stdout(&sekai(store, &["commit", world.to_str().unwrap()]));
    let log: serde_json::Value =
        serde_json::from_str(stdout(&sekai(store, &["log", "--json"]))).unwrap();
    log["result"][0]["id"].as_str().unwrap().to_owned()
}

/// Register a linked worktree at `<root>/<label>/.sekai` whose HEAD names
/// `branch`, and return its link. The store handle is dropped so the
/// binary can take the session lock.
async fn linked_worktree(
    store: impl AsRef<Path>,
    root: impl AsRef<Path>,
    label: &str,
    branch: &str,
) -> PathBuf {
    let world = root.as_ref().join(label);
    std::fs::create_dir_all(&world).unwrap();
    let link = world.join(".sekai");
    let opened = LocalStore::open(store).await.unwrap();
    opened
        .add_worktree(&link, Head::Branch(RefName::parse(branch).unwrap()))
        .await
        .unwrap();
    link
}

fn json(output: &Output) -> serde_json::Value {
    serde_json::from_str(stdout(output)).unwrap()
}

/// A failed run: its exit code and stderr.
fn failure(output: &Output) -> (Option<i32>, &str) {
    assert!(!output.status.success(), "sekai succeeded");
    (
        output.status.code(),
        std::str::from_utf8(&output.stderr).unwrap(),
    )
}

#[test]
fn create_and_delete_each_print_one_line() {
    let root = tempdir("branch-write");
    let store = init(root.path());
    let commit = first_commit(&store, root.path());

    assert_eq!(
        stdout(&sekai(&store, &["branch", "dev"])),
        format!("Branch dev set to {commit}.\n")
    );
    assert_eq!(
        stdout(&sekai(&store, &["branch", "-f", "dev", "HEAD"])),
        format!("Branch dev set to {commit}.\n")
    );
    stdout(&sekai(&store, &["branch", "old", &commit]));
    assert_eq!(
        stdout(&sekai(&store, &["branch", "-d", "dev", "old"])),
        format!("Deleted branch dev (was {commit}).\nDeleted branch old (was {commit}).\n")
    );
    assert_eq!(stdout(&sekai(&store, &["branch"])), "* main\n");
}

#[test]
fn json_reports_the_written_and_deleted_refs() {
    let root = tempdir("branch-write-json");
    let store = init(root.path());
    let commit = first_commit(&store, root.path());

    assert_eq!(
        json(&sekai(&store, &["branch", "--json", "dev"])),
        serde_json::json!({
            "command": "branch",
            "status": "ok",
            "result": {"name": "refs/heads/dev", "commit": commit},
        })
    );
    stdout(&sekai(&store, &["branch", "old"]));
    assert_eq!(
        json(&sekai(&store, &["branch", "--json", "-D", "dev", "old"]))["result"],
        serde_json::json!([
            {"name": "refs/heads/dev", "commit": commit},
            {"name": "refs/heads/old", "commit": commit},
        ])
    );
}

#[test]
fn delete_stops_at_the_first_failure() {
    let root = tempdir("branch-delete-stop");
    let store = init(root.path());
    let commit = first_commit(&store, root.path());
    for name in ["a", "b"] {
        stdout(&sekai(&store, &["branch", name]));
    }

    let output = sekai(&store, &["branch", "-d", "a", "missing", "b"]);
    assert_eq!(
        std::str::from_utf8(&output.stdout).unwrap(),
        format!("Deleted branch a (was {commit}).\n")
    );
    assert_eq!(
        failure(&output),
        (Some(1), "error: branch 'missing' not found\n")
    );

    // JSON has one result: the error, though `b` was deleted first.
    let output = sekai(&store, &["branch", "--json", "-d", "b", "missing"]);
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["status"], "error");
    assert_eq!(stdout(&sekai(&store, &["branch"])), "* main\n");
}

/// From a worktree whose HEAD is unborn, `-d` finds nothing merged: the
/// refusal hints at `-D` for a person and not in JSON.
#[tokio::test]
async fn a_refused_merge_check_hints_at_force_for_a_person_only() {
    let root = tempdir("branch-not-merged");
    let store = init(root.path());
    first_commit(&store, root.path());
    stdout(&sekai(&store, &["branch", "side"]));
    let link = linked_worktree(&store, root.path(), "fresh", "fresh").await;

    assert_eq!(
        failure(&sekai(&link, &["branch", "-d", "side"])),
        (
            Some(1),
            "error: the branch 'side' is not fully merged\n\
             hint: If you are sure you want to delete it, run 'sekai branch -D side'\n"
        )
    );
    let output = sekai(&link, &["branch", "--json", "-d", "side"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        serde_json::json!({
            "command": "branch",
            "status": "error",
            "error": "the branch 'side' is not fully merged",
        })
    );
}

/// The opened worktree's branch is "the current branch"; another
/// worktree's is refused by the store, with no path named.
#[tokio::test]
async fn a_checked_out_branch_is_refused() {
    let root = tempdir("branch-checked-out");
    let store = init(root.path());
    first_commit(&store, root.path());
    stdout(&sekai(&store, &["branch", "side"]));
    linked_worktree(&store, root.path(), "side", "side").await;

    for (args, expected) in [
        (
            &["branch", "-D", "main"][..],
            "error: cannot delete the current branch 'main'\n",
        ),
        (
            &["branch", "-f", "main"],
            "error: cannot force update the current branch 'main'\n",
        ),
        (
            &["branch", "-D", "side"],
            "error: branch is checked out by a worktree: refs/heads/side\n",
        ),
        (
            &["branch", "-f", "side"],
            "error: branch is checked out by a worktree: refs/heads/side\n",
        ),
    ] {
        assert_eq!(
            failure(&sekai(&store, args)),
            (Some(1), expected),
            "{args:?}"
        );
    }
}

#[test]
fn rename_prints_one_line_and_moves_head() {
    let root = tempdir("branch-rename");
    let store = init(root.path());
    let commit = first_commit(&store, root.path());
    stdout(&sekai(&store, &["branch", "dev"]));

    assert_eq!(
        stdout(&sekai(&store, &["branch", "-m", "trunk"])),
        "Renamed branch main to trunk.\n"
    );
    assert_eq!(
        json(&sekai(&store, &["branch", "--json", "-M", "dev", "trunk2"])),
        serde_json::json!({
            "command": "branch",
            "status": "ok",
            "result": {"name": "refs/heads/trunk2", "old": "refs/heads/dev", "commit": commit},
        })
    );
    assert_eq!(stdout(&sekai(&store, &["branch"])), "* trunk\n  trunk2\n");
    assert_eq!(
        failure(&sekai(&store, &["branch", "-m", "trunk2", "trunk"])),
        (Some(1), "error: a branch named 'trunk' already exists\n")
    );
}

/// A fresh store's unborn branch renames HEAD alone; a worktree on a
/// renamed branch follows it.
#[tokio::test]
async fn rename_carries_unborn_and_linked_heads() {
    let root = tempdir("branch-rename-heads");
    let store = init(root.path());

    assert_eq!(
        json(&sekai(&store, &["branch", "--json", "-m", "trunk"]))["result"],
        serde_json::json!({"name": "refs/heads/trunk", "old": "refs/heads/main", "commit": null})
    );
    assert_eq!(stdout(&sekai(&store, &["branch"])), "* trunk\n");

    first_commit(&store, root.path());
    stdout(&sekai(&store, &["branch", "side"]));
    let link = linked_worktree(&store, root.path(), "side", "side").await;
    stdout(&sekai(&store, &["branch", "-m", "side", "renamed"]));
    assert_eq!(stdout(&sekai(&link, &["branch"])), "* renamed\n  trunk\n");
}

#[test]
fn malformed_or_mixed_arguments_are_usage_errors() {
    let root = tempdir("branch-usage");
    let store = init(root.path());

    for args in [
        &["branch", "-d"][..],
        &["branch", "a", "b", "c"],
        &["branch", "-d", "a", "-D", "b"],
        &["branch", "new", "-d", "a"],
        &["branch", "bad..name"],
        &["branch", "-m"],
        &["branch", "-m", "a", "b", "c"],
        &["branch", "-m", "a", "-d", "b"],
    ] {
        assert_eq!(failure(&sekai(&store, args)).0, Some(2), "{args:?}");
    }
}
