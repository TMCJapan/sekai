//! `sekai push` run as a process against a local mock remote, checking the
//! ref commands, object stream, remote-tracking update, and dry-run/force
//! behavior.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use sekai_remote_client::protocol::ObjectRecord;

fn tempdir(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("sekai-cli-{name}-"))
        .tempdir()
        .unwrap()
}

/// Run the binary with an isolated credential-config root, so a push reads
/// only the credential this test stored, never the developer's real keyring
/// or fallback file.
fn sekai(store: impl AsRef<Path>, args: &[&str]) -> Output {
    let store = store.as_ref();
    let config_home = store.parent().unwrap().join("config");
    let mut command = Command::new(env!("CARGO_BIN_EXE_sekai"));
    command
        .arg("--store")
        .arg(store)
        .args(["--color", "never"])
        .args(args);
    #[cfg(windows)]
    command.env("APPDATA", &config_home);
    #[cfg(target_os = "macos")]
    command.env("HOME", &config_home);
    #[cfg(not(any(windows, target_os = "macos")))]
    command.env("XDG_CONFIG_HOME", &config_home);
    command.output().unwrap()
}

/// The fallback credential file under the test store's config root, matching
/// the platform-specific layout of `sekai-credential-local`.
#[cfg(windows)]
fn fallback_file(config_home: impl AsRef<Path>) -> PathBuf {
    config_home.as_ref().join("sekai").join("credentials.json")
}

#[cfg(target_os = "macos")]
fn fallback_file(config_home: impl AsRef<Path>) -> PathBuf {
    config_home
        .as_ref()
        .join("Library")
        .join("Application Support")
        .join("sekai")
        .join("credentials.json")
}

#[cfg(not(any(windows, target_os = "macos")))]
fn fallback_file(config_home: impl AsRef<Path>) -> PathBuf {
    config_home.as_ref().join("sekai").join("credentials.json")
}

/// Install one credential in the fallback file, as `sekai auth login` would.
fn store_credential(store: impl AsRef<Path>, remote: &str) {
    let config_home = store.as_ref().parent().unwrap().join("config");
    let path = fallback_file(&config_home);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let credential = serde_json::json!({
        "token": "session-token",
        "expires_at_ms": 4_000_000_000_000_i64,
        "display_name": "topi",
    });
    let key = sekai_credential_local::remote_key(&reqwest::Url::parse(remote).unwrap());
    let mut credentials = std::collections::BTreeMap::new();
    credentials.insert(key, credential);
    std::fs::write(&path, serde_json::to_vec(&credentials).unwrap()).unwrap();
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

fn make_world(root: impl AsRef<Path>) -> PathBuf {
    let world = root.as_ref().join("world");
    std::fs::create_dir_all(world.join("region")).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-world/region/r.1.1.mca");
    std::fs::copy(source, world.join("region/r.1.1.mca")).unwrap();
    world
}

fn commit(store: impl AsRef<Path>, world: impl AsRef<Path>) -> String {
    stdout(&sekai(
        &store,
        &["commit", world.as_ref().to_str().unwrap()],
    ));
    let log: serde_json::Value =
        serde_json::from_str(stdout(&sekai(store, &["log", "--json"]))).unwrap();
    log["result"][0]["id"].as_str().unwrap().to_owned()
}

struct Captured {
    request_line: String,
    authorization: Option<String>,
    body: Vec<u8>,
}

fn mock_remote(plan: Vec<(String, Vec<u8>)>) -> (String, std::thread::JoinHandle<Vec<Captured>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let mut captured = Vec::new();
        for (refs, push_response) in plan {
            // A deadline keeps a buggy client from hanging the suite.
            let deadline = Instant::now() + Duration::from_secs(10);
            let stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "no request arrived");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(err) => panic!("accept failed: {err}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut content_length = 0usize;
            let mut authorization = None;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        content_length = value.trim().parse().unwrap();
                    } else if name.eq_ignore_ascii_case("authorization") {
                        authorization = Some(value.trim().to_owned());
                    }
                }
            }
            let mut body = vec![0u8; content_length];
            reader.read_exact(&mut body).unwrap();
            let is_push = request_line.starts_with("POST ");
            let (content_type, response) = if is_push {
                ("application/json", push_response)
            } else {
                ("application/json", refs.into_bytes())
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response.len()
            );
            let mut stream = stream;
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(&response).unwrap();
            stream.flush().unwrap();
            captured.push(Captured {
                request_line: request_line.trim().to_owned(),
                authorization,
                body,
            });
        }
        captured
    });
    (url, handle)
}

fn decode_records(body: &[u8]) -> Vec<(u8, [u8; 32], Vec<u8>)> {
    let mut records = Vec::new();
    let mut remaining = body;
    while !remaining.is_empty() {
        let (record, rest) = postcard::take_from_bytes::<ObjectRecord>(remaining).unwrap();
        let entry = match record {
            ObjectRecord::Commands(json) => (0, [0u8; 32], json.into_bytes()),
            ObjectRecord::Blob { hash, payload } => (1, *hash.as_bytes(), payload),
            ObjectRecord::Root { hash, payload } => (2, *hash.as_bytes(), payload),
            ObjectRecord::Dim { hash, payload } => (3, *hash.as_bytes(), payload),
            ObjectRecord::Region { hash, payload } => (4, *hash.as_bytes(), payload),
            ObjectRecord::Commit(commit) => (5, commit.id.0, Vec::new()),
        };
        records.push(entry);
        remaining = rest;
    }
    records
}

fn register_origin(store: impl AsRef<Path>, url: &str) {
    stdout(&sekai(
        store,
        &["remote", "add", "origin", "foo/bar", "--remote", url],
    ));
}

fn add_origin(store: impl AsRef<Path>, url: &str) {
    register_origin(&store, url);
    store_credential(&store, url);
}

#[test]
fn pushes_active_branch_closure_and_updates_remote_tracking() {
    let root = tempdir("push");
    let store = init(root.path());
    let world = make_world(root.path());
    let tip = commit(&store, &world);

    let (url, server) = mock_remote(vec![
        (String::from(r#"{"protocol":2,"refs":[]}"#), b"{}".to_vec()),
        (
            format!(
                r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{tip}","active":true}}]}}"#
            ),
            b"{}".to_vec(),
        ),
        (
            format!(
                r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{tip}","active":true}}]}}"#
            ),
            b"{}".to_vec(),
        ),
    ]);
    add_origin(&store, &url);

    let output = sekai(&store, &["push", "--json"]);
    let json: serde_json::Value = serde_json::from_str(stdout(&output)).unwrap();
    assert_eq!(
        json["result"],
        serde_json::json!({
            "remote": "origin",
            "refs": [{
                "name": "refs/heads/main",
                "commit": tip,
                "previous": null,
            }],
            "deleted": [],
        })
    );

    // A second push against the advanced remote is already up to date and
    // sends no push request.
    let output = sekai(&store, &["push", "--json"]);
    let json: serde_json::Value = serde_json::from_str(stdout(&output)).unwrap();
    assert_eq!(
        json["result"],
        serde_json::json!({"remote": "origin", "refs": [], "deleted": []})
    );

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests[0].request_line,
        "GET /v1/repos/foo/bar/info/refs HTTP/1.1"
    );
    assert_eq!(
        requests[1].request_line,
        "POST /v1/repos/foo/bar/push HTTP/1.1"
    );
    assert_eq!(
        requests[2].request_line,
        "GET /v1/repos/foo/bar/info/refs HTTP/1.1"
    );
    assert_eq!(
        requests[1].authorization.as_deref(),
        Some("Bearer session-token")
    );

    let records = decode_records(&requests[1].body);
    assert_eq!(records[0].0, 0);
    let commands: serde_json::Value = serde_json::from_slice(&records[0].2).unwrap();
    assert_eq!(
        commands,
        serde_json::json!({
            "commands": [{
                "ref": "refs/heads/main",
                "old": null,
                "new": tip,
                "force": false,
            }]
        })
    );
    let kinds: Vec<u8> = records.iter().map(|record| record.0).collect();
    for kind in [1u8, 2, 3, 4, 5] {
        assert!(
            kinds.contains(&kind),
            "missing record kind {kind}: {kinds:?}"
        );
    }
    assert_eq!(*kinds.last().unwrap(), 5);

    // The remote-tracking ref moved with the accepted push.
    let log = sekai(&store, &["log", "origin/main", "--json"]);
    let log: serde_json::Value = serde_json::from_str(stdout(&log)).unwrap();
    assert_eq!(log["result"][0]["id"], tip);
}

#[test]
fn dry_run_and_force_plan_without_writing_until_acceptance() {
    let root = tempdir("push-ff");
    let store = init(root.path());
    let world = make_world(root.path());
    let first = commit(&store, &world);
    let second = commit(&store, &world);
    assert_ne!(first, second);

    stdout(&sekai(&store, &["branch", "old", &first]));
    let refs_first = format!(
        r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{first}","active":true}}]}}"#
    );
    let refs_second = format!(
        r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{second}","active":true}}]}}"#
    );
    let (url, server) = mock_remote(vec![
        (refs_first, b"{}".to_vec()),
        (refs_second.clone(), b"{}".to_vec()),
        (refs_second.clone(), b"{}".to_vec()),
        (refs_second, b"{}".to_vec()),
    ]);
    add_origin(&store, &url);

    // A fast-forward dry-run reports the planned move from the advertisement
    // only.
    let output = sekai(&store, &["push", "--dry-run", "--json"]);
    let json: serde_json::Value = serde_json::from_str(stdout(&output)).unwrap();
    assert_eq!(
        json["result"]["refs"][0],
        serde_json::json!({
            "name": "refs/heads/main",
            "commit": second,
            "previous": first,
        })
    );
    // Pushing `old` (first) onto remote main (second) is a rewind, so it is
    // a non-fast-forward until forced.
    let rejected = sekai(&store, &["push", "origin", "old:main"]);
    assert_eq!(rejected.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("non-fast-forward"),
        "{}",
        String::from_utf8_lossy(&rejected.stderr)
    );
    stdout(&sekai(
        &store,
        &["push", "origin", "old:main", "--force", "--json"],
    ));

    let requests = server.join().unwrap();
    let methods: Vec<&str> = requests
        .iter()
        .map(|request| request.request_line.split_whitespace().next().unwrap())
        .collect();
    // dry-run GET, rejected GET, forced GET + POST.
    assert_eq!(methods, ["GET", "GET", "GET", "POST"]);
    let records = decode_records(&requests[3].body);
    let commands: serde_json::Value = serde_json::from_slice(&records[0].2).unwrap();
    assert_eq!(commands["commands"][0]["force"], true);
    assert_eq!(commands["commands"][0]["old"], second);
    assert_eq!(commands["commands"][0]["new"], first);
}

#[test]
fn deletes_a_non_active_remote_ref() {
    let root = tempdir("push-delete");
    let store = init(root.path());
    let world = make_world(root.path());
    let tip = commit(&store, &world);

    let refs = format!(
        r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{tip}","active":true}},{{"name":"refs/remotes/origin/old","commit":"{tip}"}},{{"name":"refs/heads/old","commit":"{tip}"}}]}}"#
    );
    let (url, server) = mock_remote(vec![
        (refs, b"{}".to_vec()),
        (String::from(r#"{"refs":[]}"#), b"{}".to_vec()),
    ]);
    add_origin(&store, &url);

    let output = sekai(
        &store,
        &["push", "origin", "refs/heads/old", "--delete", "--json"],
    );
    let json: serde_json::Value = serde_json::from_str(stdout(&output)).unwrap();
    assert_eq!(
        json["result"]["deleted"],
        serde_json::json!([{
            "name": "refs/heads/old",
            "commit": tip,
        }])
    );
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
    let records = decode_records(&requests[1].body);
    let commands: serde_json::Value = serde_json::from_slice(&records[0].2).unwrap();
    assert_eq!(
        commands,
        serde_json::json!({
            "commands": [{
                "ref": "refs/heads/old",
                "old": tip,
                "new": null,
                "force": false,
            }]
        })
    );
}

#[test]
fn sends_only_objects_not_covered_by_remote_tracking_refs() {
    let root = tempdir("push-closure");
    let store = init(root.path());
    let world = make_world(root.path());
    let first = commit(&store, &world);
    let refs_first = format!(
        r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{first}","active":true}}]}}"#
    );
    let (url, server) = mock_remote(vec![
        (String::from(r#"{"protocol":2,"refs":[]}"#), b"{}".to_vec()),
        (String::from(r#"{"refs":[]}"#), b"{}".to_vec()),
        (refs_first, b"{}".to_vec()),
        (String::from(r#"{"refs":[]}"#), b"{}".to_vec()),
    ]);
    add_origin(&store, &url);

    stdout(&sekai(&store, &["push"]));
    let second = commit(&store, &world);
    assert_ne!(first, second);
    stdout(&sekai(&store, &["push"]));

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 4);
    let first_records = decode_records(&requests[1].body);
    assert!(
        first_records.len() > 2,
        "the first push uploads the closure"
    );
    let second_records = decode_records(&requests[3].body);
    let kinds: Vec<u8> = second_records.iter().map(|record| record.0).collect();
    assert_eq!(kinds, [0, 5], "the second push sends only the new commit");
    let commands: serde_json::Value = serde_json::from_slice(&second_records[0].2).unwrap();
    assert_eq!(commands["commands"][0]["old"], first);
    assert_eq!(commands["commands"][0]["new"], second);
}

#[test]
fn pushes_local_tags_with_tags_flag() {
    let root = tempdir("push-tags");
    let store = init(root.path());
    let world = make_world(root.path());
    let tip = commit(&store, &world);
    stdout(&sekai(&store, &["tag", "v1"]));

    let (url, server) = mock_remote(vec![
        (String::from(r#"{"protocol":2,"refs":[]}"#), b"{}".to_vec()),
        (String::from(r#"{"refs":[]}"#), b"{}".to_vec()),
    ]);
    add_origin(&store, &url);

    let output = sekai(&store, &["push", "--tags", "--json"]);
    let json: serde_json::Value = serde_json::from_str(stdout(&output)).unwrap();
    assert_eq!(
        json["result"]["refs"],
        serde_json::json!([{
            "name": "refs/tags/v1",
            "commit": tip,
            "previous": null,
        }])
    );
    let requests = server.join().unwrap();
    let records = decode_records(&requests[1].body);
    let commands: serde_json::Value = serde_json::from_slice(&records[0].2).unwrap();
    assert_eq!(
        commands,
        serde_json::json!({
            "commands": [{
                "ref": "refs/tags/v1",
                "old": null,
                "new": tip,
                "force": false,
            }]
        })
    );
}

#[test]
fn pushes_tags_in_addition_to_refspecs() {
    let root = tempdir("push-tags-refspec");
    let store = init(root.path());
    let world = make_world(root.path());
    let tip = commit(&store, &world);
    stdout(&sekai(&store, &["tag", "v1"]));

    let (url, server) = mock_remote(vec![
        (String::from(r#"{"protocol":2,"refs":[]}"#), b"{}".to_vec()),
        (String::from(r#"{"refs":[]}"#), b"{}".to_vec()),
    ]);
    add_origin(&store, &url);

    let output = sekai(&store, &["push", "origin", "main", "--tags", "--json"]);
    let json: serde_json::Value = serde_json::from_str(stdout(&output)).unwrap();
    let refs = json["result"]["refs"].as_array().unwrap();
    assert_eq!(
        refs,
        &[
            serde_json::json!({
                "name": "refs/heads/main",
                "commit": tip,
                "previous": null,
            }),
            serde_json::json!({
                "name": "refs/tags/v1",
                "commit": tip,
                "previous": null,
            }),
        ]
    );
    let requests = server.join().unwrap();
    let records = decode_records(&requests[1].body);
    let commands: serde_json::Value = serde_json::from_slice(&records[0].2).unwrap();
    assert_eq!(
        commands,
        serde_json::json!({
            "commands": [
                {
                    "ref": "refs/heads/main",
                    "old": null,
                    "new": tip,
                    "force": false,
                },
                {
                    "ref": "refs/tags/v1",
                    "old": null,
                    "new": tip,
                    "force": false,
                },
            ]
        })
    );
}

#[test]
fn rejects_unverifiable_fast_forward_when_the_remote_commit_is_not_stored_locally() {
    let root = tempdir("push-unknown-old");
    let store = init(root.path());
    let world = make_world(root.path());
    let tip = commit(&store, &world);
    let unknown = "9".repeat(64);
    assert_ne!(tip, unknown);

    let refs = format!(
        r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{unknown}","active":true}}]}}"#
    );
    let (url, server) = mock_remote(vec![(refs, b"{}".to_vec())]);
    add_origin(&store, &url);

    let output = sekai(&store, &["push", "origin", "main"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("is not stored locally; fetch first"),
        "{stderr}"
    );
    assert!(!stderr.contains("non-fast-forward"), "{stderr}");
    assert_eq!(server.join().unwrap().len(), 1);
}

#[test]
fn requires_a_stored_credential_before_sending_a_push() {
    let root = tempdir("push-auth");
    let store = init(root.path());
    let world = make_world(root.path());
    let first = commit(&store, &world);
    let second = commit(&store, &world);
    assert_ne!(first, second);

    let refs = format!(
        r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{first}","active":true}}]}}"#
    );
    let (url, server) = mock_remote(vec![(refs, b"{}".to_vec())]);
    register_origin(&store, &url);

    let output = sekai(&store, &["push", "origin", "main"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not logged in"), "{stderr}");
    assert!(stderr.contains("sekai auth login"), "{stderr}");
    assert_eq!(server.join().unwrap().len(), 1);
}
