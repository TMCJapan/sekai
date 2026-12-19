//! `sekai log` run as a process over a local store, so stdout and the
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

/// A failed run: its exit code and stderr.
fn failure(output: &Output) -> (Option<i32>, &str) {
    assert!(!output.status.success(), "sekai succeeded");
    (
        output.status.code(),
        std::str::from_utf8(&output.stderr).unwrap(),
    )
}

/// A store under `root` and an empty world to commit.
fn init(root: impl AsRef<Path>) -> (PathBuf, PathBuf) {
    let store = root.as_ref().join("store");
    stdout(&sekai(&store, &["init"]));
    let world = root.as_ref().join("world");
    std::fs::create_dir_all(&world).unwrap();
    (store, world)
}

fn commit(store: impl AsRef<Path>, world: impl AsRef<Path>) {
    stdout(&sekai(store, &["commit", world.as_ref().to_str().unwrap()]));
}

/// The commit IDs `log --json <args>` lists, in order.
fn logged(store: impl AsRef<Path>, args: &[&str]) -> Vec<String> {
    let output = sekai(store, &[&["log", "--json"], args].concat());
    let envelope: serde_json::Value = serde_json::from_str(stdout(&output)).unwrap();
    envelope["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|commit| commit["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn shows_heads_history_newest_first() {
    let root = tempdir("log-head");
    let (store, world) = init(root.path());
    commit(&store, &world);
    let first = logged(&store, &[]);
    commit(&store, &world);
    let history = logged(&store, &[]);

    assert_eq!(history.len(), 2);
    assert_eq!(history[1..], first);
    let human = sekai(&store, &["log"]);
    let lines: Vec<&str> = stdout(&human).lines().collect();
    assert_eq!(lines.len(), 2);
    for (line, id) in lines.iter().zip(&history) {
        assert!(line.starts_with(&format!("{id}\t")), "{line}");
    }
}

#[test]
fn a_revision_starts_the_history_elsewhere() {
    let root = tempdir("log-revision");
    let (store, world) = init(root.path());
    commit(&store, &world);
    commit(&store, &world);
    let history = logged(&store, &[]);

    assert_eq!(logged(&store, &["HEAD~1"]), history[1..]);
    assert_eq!(logged(&store, &[&history[1]]), history[1..]);
    assert_eq!(logged(&store, &["main"]), history);

    // A short commit ID resolves like a full one, case-insensitively, and
    // accepts a `~` step.
    let short = &history[1][..7];
    assert_eq!(logged(&store, &[short]), history[1..]);
    assert_eq!(logged(&store, &[&short.to_ascii_uppercase()]), history[1..]);
    let parent = format!("{}~", &history[0][..7]);
    assert_eq!(logged(&store, &[&parent]), history[1..]);

    let missing = sekai(&store, &["log", "0000000"]);
    let (code, stderr) = failure(&missing);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("unknown commit: 0000000"), "{stderr}");
}

#[test]
fn a_range_leaves_out_the_excluded_history() {
    let root = tempdir("log-range");
    let (store, world) = init(root.path());
    for _ in 0..3 {
        commit(&store, &world);
    }
    let history = logged(&store, &[]);

    assert_eq!(logged(&store, &["HEAD~2..HEAD~1"]), history[1..2]);
    assert_eq!(logged(&store, &["HEAD~2.."]), history[..2]);
    assert_eq!(
        logged(&store, &[&format!("{}..", history[1])]),
        history[..1]
    );
    assert_eq!(logged(&store, &["..HEAD~1"]), [] as [String; 0]);
    // An empty range prints nothing and still succeeds.
    assert_eq!(stdout(&sekai(&store, &["log", "HEAD.."])), "");
}

#[tokio::test]
async fn other_branch_commits_stay_out_of_heads_history() {
    let root = tempdir("log-branches");
    let (store, world) = init(root.path());
    commit(&store, &world);
    let main = logged(&store, &[]);

    // A linked worktree whose HEAD names `dev` records `dev`'s first
    // commit, a new root.
    let link = root.path().join("dev").join(".sekai");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    LocalStore::open(&store)
        .await
        .unwrap()
        .add_worktree(&link, Head::Branch(RefName::parse("dev").unwrap()))
        .await
        .unwrap();
    commit(&link, &world);
    let dev = logged(&link, &[]);

    assert_eq!(dev.len(), 1);
    assert_ne!(dev, main);
    assert_eq!(logged(&store, &[]), main);
    assert_eq!(logged(&store, &["dev"]), dev);
    assert_eq!(logged(&link, &["main"]), main);
    assert_eq!(logged(&store, &["main..dev"]), dev);
    assert_eq!(logged(&link, &["..main"]), main);
}

#[test]
fn an_unborn_head_has_no_history() {
    let root = tempdir("log-unborn");
    let (store, _world) = init(root.path());

    let human = sekai(&store, &["log"]);
    let (code, stderr) = failure(&human);
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("your current branch 'main' does not have any commits yet"),
        "{stderr}"
    );

    let output = sekai(&store, &["log", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["command"], "log");
    assert_eq!(envelope["status"], "error");
}

#[test]
fn a_malformed_range_is_a_usage_error() {
    let root = tempdir("log-malformed");
    let (store, _world) = init(root.path());

    for range in ["a b", "main...dev", "a..b..c"] {
        let (code, _) = failure(&sekai(&store, &["log", range]));
        assert_eq!(code, Some(2), "{range}");
    }
}
