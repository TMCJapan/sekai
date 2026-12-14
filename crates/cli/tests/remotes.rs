//! `sekai remote` run as a process over a local store, so stdout and the
//! exit code are what a script sees.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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

fn json(output: &Output) -> serde_json::Value {
    serde_json::from_str(stdout(output)).unwrap()
}

#[test]
fn adds_and_lists_remotes() {
    let root = tempdir("remote-add");
    let store = init(root.path());

    assert_eq!(
        stdout(&sekai(
            &store,
            &[
                "remote",
                "add",
                "origin",
                "foo/bar",
                "--remote",
                "https://example.com/",
            ]
        )),
        "Added remote origin (foo/bar at https://example.com)\n"
    );
    assert_eq!(
        stdout(&sekai(
            &store,
            &[
                "remote",
                "add",
                "Hub/main",
                "other/repo",
                "--remote",
                "http://localhost:8787",
            ]
        )),
        "Added remote Hub/main (other/repo at http://localhost:8787)\n"
    );
    assert_eq!(
        stdout(&sekai(&store, &["remote", "list"])),
        "Hub/main\tother/repo\thttp://localhost:8787\n\
         origin\tfoo/bar\thttps://example.com\n"
    );
}

#[test]
fn json_reports_the_written_record_and_the_listing() {
    let root = tempdir("remote-json");
    let store = init(root.path());
    let added = json(&sekai(
        &store,
        &[
            "remote",
            "add",
            "origin",
            "foo/bar",
            "--remote",
            "https://example.com",
            "--json",
        ],
    ));
    assert_eq!(
        added,
        serde_json::json!({
            "command": "remote",
            "status": "ok",
            "result": {
                "name": "origin",
                "repo": "foo/bar",
                "base_uri": "https://example.com",
            },
        })
    );
    assert_eq!(
        json(&sekai(&store, &["remote", "list", "--json"]))["result"],
        serde_json::json!([{
            "name": "origin",
            "repo": "foo/bar",
            "base_uri": "https://example.com",
        }])
    );
}

#[test]
fn a_duplicate_name_is_refused_and_keeps_the_first_record() {
    let root = tempdir("remote-duplicate");
    let store = init(root.path());
    stdout(&sekai(
        &store,
        &[
            "remote",
            "add",
            "origin",
            "foo/bar",
            "--remote",
            "https://example.com",
        ],
    ));

    let output = sekai(
        &store,
        &[
            "remote",
            "add",
            "origin",
            "other/repo",
            "--remote",
            "https://other.example",
        ],
    );
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        std::str::from_utf8(&output.stderr).unwrap(),
        "error: a remote named 'origin' already exists\n"
    );
    assert_eq!(
        stdout(&sekai(&store, &["remote", "list"])),
        "origin\tfoo/bar\thttps://example.com\n"
    );
}

#[test]
fn malformed_names_addresses_and_urls_are_usage_errors() {
    let root = tempdir("remote-usage");
    let store = init(root.path());
    for args in [
        vec![
            "remote",
            "add",
            "bad name",
            "foo/bar",
            "--remote",
            "https://x",
        ],
        vec!["remote", "add", "origin", "foo", "--remote", "https://x"],
        vec!["remote", "add", "origin", "foo/bar", "--remote", "ftp://x"],
        vec![
            "remote",
            "add",
            "origin",
            "foo/bar",
            "--remote",
            "not a url",
        ],
    ] {
        let output = sekai(&store, &args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
    assert_eq!(stdout(&sekai(&store, &["remote", "list"])), "");
}

#[test]
fn a_missing_store_fails_with_an_error_envelope() {
    let root = tempdir("remote-missing");
    let output = sekai(root.path().join("absent"), &["remote", "list", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["command"], "remote");
    assert_eq!(envelope["status"], "error");
}
