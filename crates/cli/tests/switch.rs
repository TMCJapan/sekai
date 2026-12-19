//! `sekai switch` run as a process over a local store, so stdout, stderr,
//! and the exit code are what a script sees.

mod common;

use common::{chunk_nbt, failure, json, sekai, stdout, tempdir};

use std::path::{Path, PathBuf};

fn write_region(path: impl AsRef<Path>, marker: &str) {
    let path = path.as_ref();
    let mut builder = sekai_anvil::RegionBuilder::new(0, 0, 0).unwrap();
    builder.stage_chunk(0, 0, &chunk_nbt(marker)).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, builder.image().unwrap()).unwrap();
}

/// A store whose `dev` holds an empty world and whose `main`, checked
/// out, holds `region/r.0.0.mca`: `(store, world)`.
fn store_with_branches(root: impl AsRef<Path>) -> (PathBuf, PathBuf) {
    let store = root.as_ref().join("store");
    let world = root.as_ref().join("world");
    std::fs::create_dir_all(&world).unwrap();
    let world_arg = world.to_str().unwrap();
    stdout(&sekai(&store, &["init"]));
    stdout(&sekai(&store, &["commit", world_arg]));
    stdout(&sekai(&store, &["branch", "dev"]));
    write_region(world.join("region/r.0.0.mca"), "main");
    stdout(&sekai(&store, &["commit", world_arg]));
    (store, world)
}

#[test]
fn switches_the_world_and_head_to_a_branch() {
    let root = tempdir("switch-human");
    let (store, world) = store_with_branches(root.path());
    let world_arg = world.to_str().unwrap();
    let region = world.join("region/r.0.0.mca");

    assert_eq!(
        stdout(&sekai(&store, &["switch", world_arg, "dev"])),
        "Switched to branch 'dev': 0 files rewritten, 1 files deleted, 0 chunks restored\n"
    );
    assert!(!region.exists());
    assert_eq!(stdout(&sekai(&store, &["branch"])), "* dev\n  main\n");
    assert_eq!(
        stdout(&sekai(&store, &["switch", world_arg, "dev"])),
        "Already on 'dev'\n"
    );

    stdout(&sekai(&store, &["switch", world_arg, "main"]));
    assert!(region.exists());
    assert_eq!(stdout(&sekai(&store, &["branch"])), "  dev\n* main\n");
}

#[test]
fn reports_the_switch_as_json() {
    let root = tempdir("switch-json");
    let (store, world) = store_with_branches(root.path());
    let world_arg = world.to_str().unwrap();
    let dev = json(&sekai(&store, &["log", "dev", "--json"]))["result"][0]["id"].clone();

    let switched = json(&sekai(&store, &["switch", world_arg, "dev", "--json"]));
    assert_eq!(
        switched,
        serde_json::json!({
            "command": "switch",
            "status": "ok",
            "result": {
                "branch": "refs/heads/dev",
                "commit": dev,
                "switched": true,
                "files_written": 0,
                "files_deleted": 1,
                "chunks_restored": 0,
            },
        })
    );
    let again = json(&sekai(
        &store,
        &["switch", world_arg, "dev", "--json", "--timing"],
    ));
    assert_eq!(again["result"]["switched"], false);
    assert_eq!(again["result"]["commit"], dev);
    assert!(again["result"].get("total_ms").is_none());
}

#[test]
fn a_missing_branch_fails_and_touches_nothing() {
    let root = tempdir("switch-missing");
    let (store, world) = store_with_branches(root.path());
    let world_arg = world.to_str().unwrap();

    let output = sekai(&store, &["switch", world_arg, "gone"]);
    let (code, stderr) = failure(&output);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("invalid reference: gone"), "{stderr}");
    assert!(world.join("region/r.0.0.mca").exists());

    let output = sekai(&store, &["switch", world_arg, "gone", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["command"], "switch");
    assert_eq!(envelope["status"], "error");
    assert_eq!(stdout(&sekai(&store, &["branch"])), "  dev\n* main\n");
}

/// `switch` takes a branch name, never a revision: `~<n>`, `HEAD`, and a
/// commit ID are usage errors.
#[test]
fn only_a_branch_name_is_accepted() {
    let root = tempdir("switch-usage");
    let (store, world) = store_with_branches(root.path());
    let world_arg = world.to_str().unwrap();
    let commit = "1b".repeat(32);

    for target in ["main~1", "HEAD", commit.as_str()] {
        let output = sekai(&store, &["switch", world_arg, target]);
        assert_eq!(failure(&output).0, Some(2), "{target}");
    }
    assert_eq!(failure(&sekai(&store, &["switch", world_arg])).0, Some(2));
}
