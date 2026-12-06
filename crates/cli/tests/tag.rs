//! `sekai tag` run as a process over a local store, so stdout and the
//! exit code are what a script sees.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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

fn init(root: impl AsRef<Path>) -> PathBuf {
    let store = root.as_ref().join("store");
    stdout(&sekai(&store, &["init"]));
    store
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

#[test]
fn a_fresh_store_lists_no_tags() {
    let root = tempdir("tag-fresh");
    let store = init(root.path());

    assert_eq!(stdout(&sekai(&store, &["tag"])), "");
    assert_eq!(
        stdout(&sekai(&store, &["tag", "--json"])),
        "{\"command\":\"tag\",\"status\":\"ok\",\"result\":[]}\n"
    );
}

#[test]
fn create_and_delete_each_print_one_line() {
    let root = tempdir("tag-write");
    let store = init(root.path());
    let commit = first_commit(&store, root.path());

    assert_eq!(
        stdout(&sekai(&store, &["tag", "v2"])),
        format!("Tag v2 set to {commit}.\n")
    );
    assert_eq!(
        stdout(&sekai(&store, &["tag", "-f", "v2", "HEAD"])),
        format!("Tag v2 set to {commit}.\n")
    );
    // A tag may share its name with a branch.
    stdout(&sekai(&store, &["tag", "main", &commit]));
    assert_eq!(stdout(&sekai(&store, &["tag"])), "main\nv2\n");

    assert_eq!(
        stdout(&sekai(&store, &["tag", "-d", "v2", "main"])),
        format!("Deleted tag 'v2' (was {commit})\nDeleted tag 'main' (was {commit})\n")
    );
    assert_eq!(stdout(&sekai(&store, &["tag"])), "");
    assert_eq!(stdout(&sekai(&store, &["branch"])), "* main\n");
}

#[test]
fn json_reports_the_listed_written_and_deleted_tags() {
    let root = tempdir("tag-json");
    let store = init(root.path());
    let commit = first_commit(&store, root.path());

    assert_eq!(
        json(&sekai(&store, &["tag", "--json", "v1"])),
        serde_json::json!({
            "command": "tag",
            "status": "ok",
            "result": {"name": "refs/tags/v1", "commit": commit},
        })
    );
    stdout(&sekai(&store, &["tag", "v2"]));
    let both = serde_json::json!([
        {"name": "refs/tags/v1", "commit": commit},
        {"name": "refs/tags/v2", "commit": commit},
    ]);
    assert_eq!(json(&sekai(&store, &["tag", "--json"]))["result"], both);
    assert_eq!(
        json(&sekai(&store, &["tag", "--json", "-d", "v1", "v2"]))["result"],
        both
    );
}

#[test]
fn refusals_word_their_cause_as_git_does() {
    let root = tempdir("tag-refused");
    let store = init(root.path());
    assert_eq!(
        failure(&sekai(&store, &["tag", "v1"])),
        (
            Some(1),
            "error: your current branch 'main' does not have any commits yet\n"
        )
    );

    first_commit(&store, root.path());
    stdout(&sekai(&store, &["tag", "v1"]));
    assert_eq!(
        failure(&sekai(&store, &["tag", "v1"])),
        (Some(1), "error: tag 'v1' already exists\n")
    );
    let output = sekai(&store, &["tag", "--json", "v1"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        serde_json::json!({
            "command": "tag",
            "status": "error",
            "error": "tag 'v1' already exists",
        })
    );
}

#[test]
fn delete_stops_at_the_first_failure() {
    let root = tempdir("tag-delete-stop");
    let store = init(root.path());
    let commit = first_commit(&store, root.path());
    for name in ["a", "b"] {
        stdout(&sekai(&store, &["tag", name]));
    }

    let output = sekai(&store, &["tag", "-d", "a", "missing", "b"]);
    assert_eq!(
        std::str::from_utf8(&output.stdout).unwrap(),
        format!("Deleted tag 'a' (was {commit})\n")
    );
    assert_eq!(
        failure(&output),
        (Some(1), "error: tag 'missing' not found\n")
    );
    assert_eq!(stdout(&sekai(&store, &["tag"])), "b\n");
}

#[test]
fn force_goes_only_with_creation() {
    let root = tempdir("tag-force-usage");
    let store = init(root.path());
    for args in [&["tag", "-f"][..], &["tag", "-f", "-d", "a"]] {
        assert_eq!(sekai(&store, args).status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn revisions_name_tags_and_refuse_an_ambiguous_name() {
    let root = tempdir("tag-revision");
    let store = init(root.path());
    let commit = first_commit(&store, root.path());
    let world_dir = root.path().join("world");
    let world = world_dir.to_str().unwrap();
    stdout(&sekai(&store, &["tag", "v1"]));

    assert_eq!(
        json(&sekai(&store, &["diff", "--json", "v1", "HEAD"]))["result"],
        serde_json::json!([])
    );
    stdout(&sekai(&store, &["checkout", world, "tags/v1"]));
    assert_eq!(
        stdout(&sekai(&store, &["tag", "v2", "refs/tags/v1"])),
        format!("Tag v2 set to {commit}.\n")
    );

    // A tag sharing a branch's name leaves the bare name ambiguous; Git
    // would warn and take the tag.
    stdout(&sekai(&store, &["tag", "main"]));
    for args in [&["diff", "main", "HEAD"][..], &["checkout", world, "main"]] {
        let output = sekai(&store, args);
        let (code, stderr) = failure(&output);
        assert_eq!(code, Some(1), "{args:?}");
        assert!(
            stderr.contains("refname 'main' is ambiguous: refs/tags/main, refs/heads/main\n"),
            "{args:?}: {stderr}"
        );
    }
    stdout(&sekai(&store, &["diff", "tags/main", "heads/main"]));
    stdout(&sekai(&store, &["checkout", world, "heads/main"]));
}
