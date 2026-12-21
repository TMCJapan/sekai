//! `sekai fetch` run as a process against a local mock remote, checking the
//! remote-tracking refs and objects it stores.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use sekai_anvil::{Chunk, RegionImage};
use sekai_app::{CommitId, DimHash, RegionHash, RootHash, commit_hash, hash_bytes};
use sekai_remote_client::protocol::{CommitRecord, ObjectRecord};
use sekai_util::RegionKind;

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

fn push_record(out: &mut Vec<u8>, record: &ObjectRecord) {
    postcard::to_extend(record, out).unwrap();
}

struct Fixture {
    commit: CommitId,
    root: RootHash,
    object_stream: Vec<u8>,
}

fn fixture() -> Fixture {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test-world");
    let image =
        RegionImage::from_bytes(std::fs::read(root.join("region/r.1.1.mca")).unwrap(), 1, 1)
            .unwrap();
    let mut payload = Vec::new();
    let mut coords = (0, 0);
    image
        .visit_chunks(|chunk| {
            if payload.is_empty() {
                payload = chunk.payload.to_vec();
                coords = (chunk.x, chunk.z);
                false
            } else {
                true
            }
        })
        .unwrap();
    let blob_hash = Chunk::new(RegionKind::Region, 0, 0, &payload)
        .normalized_hash()
        .unwrap();
    let (x, z) = coords;
    let rx = x.div_euclid(32);
    let rz = z.div_euclid(32);
    let cx = u8::try_from(x.rem_euclid(32)).unwrap();
    let cz = u8::try_from(z.rem_euclid(32)).unwrap();

    let mut region = Vec::new();
    region.push(cx);
    region.push(cz);
    region.extend_from_slice(blob_hash.as_bytes());
    let region_hash = hash_bytes(&[b"sekai-region-tree-v1\0".as_slice(), &region].concat());

    let mut dim = Vec::new();
    dim.extend_from_slice(&0i32.to_be_bytes());
    dim.extend_from_slice(&rx.to_be_bytes());
    dim.extend_from_slice(&rz.to_be_bytes());
    dim.extend_from_slice(&region_hash);
    let dim_hash = hash_bytes(&[b"sekai-dim-tree-v1\0".as_slice(), &dim].concat());

    let mut root_node = Vec::new();
    root_node.extend_from_slice(&sekai_app::Dimension::OVERWORLD.raw().to_be_bytes());
    root_node.extend_from_slice(&dim_hash);
    let root_hash = RootHash::new(hash_bytes(
        &[b"sekai-root-tree-v1\0".as_slice(), &root_node].concat(),
    ));

    let created_at_ms = 1_700_000_000_000u64;
    let commit = commit_hash(&[], created_at_ms, root_hash);
    let mut object_stream = Vec::new();
    push_record(
        &mut object_stream,
        &ObjectRecord::Blob {
            hash: blob_hash,
            payload,
        },
    );
    push_record(
        &mut object_stream,
        &ObjectRecord::Region {
            hash: RegionHash::new(region_hash),
            payload: region,
        },
    );
    push_record(
        &mut object_stream,
        &ObjectRecord::Dim {
            hash: DimHash::new(dim_hash),
            payload: dim,
        },
    );
    push_record(
        &mut object_stream,
        &ObjectRecord::Root {
            hash: root_hash,
            payload: root_node,
        },
    );
    push_record(
        &mut object_stream,
        &ObjectRecord::Commit(CommitRecord {
            id: commit,
            created_at_ms,
            parents: Vec::new(),
            root: root_hash,
        }),
    );
    Fixture {
        commit,
        root: root_hash,
        object_stream,
    }
}

fn commit_record(parents: &[CommitId], created_at_ms: u64, root: RootHash) -> (CommitId, Vec<u8>) {
    let id = commit_hash(parents, created_at_ms, root);
    let mut out = Vec::new();
    push_record(
        &mut out,
        &ObjectRecord::Commit(CommitRecord {
            id,
            created_at_ms,
            parents: parents.to_vec(),
            root,
        }),
    );
    (id, out)
}

struct Captured {
    request_line: String,
    body: Vec<u8>,
}

fn mock_remote(
    refs: String,
    stream_payload: Vec<u8>,
    requests: usize,
) -> (String, std::thread::JoinHandle<Vec<Captured>>) {
    let plan = vec![(refs, stream_payload); requests];
    mock_remote_plan(plan)
}

fn mock_remote_plan(
    plan: Vec<(String, Vec<u8>)>,
) -> (String, std::thread::JoinHandle<Vec<Captured>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut captured = Vec::new();
        for (refs, stream_payload) in plan {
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
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    content_length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0u8; content_length];
            reader.read_exact(&mut body).unwrap();
            let is_fetch = request_line.starts_with("POST ");
            let (content_type, response) = if is_fetch {
                ("application/octet-stream", stream_payload)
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
                body,
            });
        }
        captured
    });
    (url, handle)
}

#[test]
fn fetches_objects_and_remote_tracking_ref_without_moving_local_refs() {
    let fixture = fixture();
    let refs = format!(
        r#"{{"protocol":2,"repository":"foo/bar","schema_version":10,"hash":"blake3-256","active":"main","refs":[{{"name":"refs/heads/main","commit":"{}","active":true,"created_at_ms":1}}],"capabilities":[]}}"#,
        fixture.commit
    );
    let (url, server) = mock_remote(refs, fixture.object_stream.clone(), 2);
    let root = tempdir("fetch");
    let store = init(root.path());
    stdout(&sekai(
        &store,
        &["remote", "add", "origin", "foo/bar", "--remote", &url],
    ));

    let output = sekai(&store, &["fetch", "--json"]);
    let json = serde_json::from_str::<serde_json::Value>(stdout(&output)).unwrap();
    assert_eq!(
        json["result"],
        serde_json::json!({
            "remote": "origin",
            "refs": [{
                "name": "refs/remotes/origin/main",
                "commit": fixture.commit.to_string(),
                "previous": null,
            }],
            "pruned": [],
        })
    );
    let requests = server.join().unwrap();
    assert_eq!(
        requests[0].request_line,
        "GET /v1/repos/foo/bar/info/refs HTTP/1.1"
    );
    assert_eq!(
        requests[1].request_line,
        "POST /v1/repos/foo/bar/fetch HTTP/1.1"
    );
    let body: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(
        body["want"],
        serde_json::json!([fixture.commit.to_string()])
    );
    assert_eq!(body["have"], serde_json::json!([]));

    // The remote-tracking ref now resolves, while local `main` stays unborn.
    let log = sekai(&store, &["log", "origin/main", "--json"]);
    let log_json: serde_json::Value = serde_json::from_str(stdout(&log)).unwrap();
    let entries = log_json["result"].clone();
    assert_eq!(entries[0]["id"], fixture.commit.to_string());
    let branches = sekai(&store, &["branch", "--json"]);
    let branches_json: serde_json::Value = serde_json::from_str(stdout(&branches)).unwrap();
    let listed = branches_json["result"].clone();
    assert_eq!(listed[0]["name"], "refs/heads/main");
    assert!(listed[0]["commit"].is_null());

    // The fetched blob and snapshot tree survive a checkout into a world.
    let world = root.path().join("world");
    std::fs::create_dir_all(world.join("region")).unwrap();
    let checkout = sekai(
        &store,
        &[
            "checkout",
            world.to_str().unwrap(),
            &fixture.commit.to_string(),
        ],
    );
    stdout(&checkout);
    assert!(world.join("region/r.1.1.mca").is_file());
}

#[test]
fn fast_forward_rejects_non_fast_forward_and_force_moves() {
    let fixture = fixture();
    let refs = |commit: CommitId| {
        format!(
            r#"{{"protocol":2,"refs":[{{"name":"main","commit":"{commit}","active":true,"created_at_ms":1}}]}}"#
        )
    };
    let root = tempdir("fetch-ff");
    let store = init(root.path());

    // Initial fetch: one commit with its closure.
    let (url, server) = mock_remote(refs(fixture.commit), fixture.object_stream, 2);
    stdout(&sekai(
        &store,
        &["remote", "add", "origin", "foo/bar", "--remote", &url],
    ));
    stdout(&sekai(&store, &["fetch"]));
    server.join().unwrap();

    // The next fetch delivers one child commit only; its tree is already local.
    let (child, child_record) = commit_record(&[fixture.commit], 1_700_000_000_001, fixture.root);
    let (url, server) = mock_remote(refs(child), child_record, 2);
    stdout(&sekai(
        &store,
        &["remote", "add", "upstream", "foo/bar", "--remote", &url],
    ));
    stdout(&sekai(&store, &["fetch", "upstream"]));
    server.join().unwrap();
    let log = sekai(&store, &["log", "upstream/main", "--json"]);
    let log_json: serde_json::Value = serde_json::from_str(stdout(&log)).unwrap();
    assert_eq!(log_json["result"][0]["id"], child.to_string());

    // An unrelated commit is refused; refs stay where they were. The
    // objects still land in the append-only store, so the follow-up
    // --force fetch needs only the advertisement.
    let (unrelated, unrelated_record) = commit_record(&[], 1_800_000_000_000, fixture.root);
    let (url, server) = mock_remote(refs(unrelated), unrelated_record, 3);
    stdout(&sekai(
        &store,
        &["remote", "add", "other", "foo/bar", "--remote", &url],
    ));
    let rejected = sekai(
        &store,
        &["fetch", "other", "main:refs/remotes/upstream/main"],
    );
    assert_eq!(rejected.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("non-fast-forward"),
        "{}",
        String::from_utf8_lossy(&rejected.stderr)
    );
    let log = sekai(&store, &["log", "upstream/main", "--json"]);
    let log_json: serde_json::Value = serde_json::from_str(stdout(&log)).unwrap();
    assert_eq!(
        log_json["result"][0]["id"],
        child.to_string(),
        "ref moved on rejection"
    );

    stdout(&sekai(
        &store,
        &[
            "fetch",
            "other",
            "main:refs/remotes/upstream/main",
            "--force",
        ],
    ));
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3, "GET + fetch + GET for the forced update");
    let log = sekai(&store, &["log", "upstream/main", "--json"]);
    let log_json: serde_json::Value = serde_json::from_str(stdout(&log)).unwrap();
    assert_eq!(log_json["result"][0]["id"], unrelated.to_string());
}

#[test]
fn prune_deletes_remote_tracking_refs_the_remote_dropped() {
    let fixture = fixture();
    let refs_two = format!(
        r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{c}","active":true}},{{"name":"refs/heads/dev","commit":"{c}"}}]}}"#,
        c = fixture.commit
    );
    let refs_one = format!(
        r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{c}","active":true}}]}}"#,
        c = fixture.commit
    );
    let root = tempdir("fetch-prune");
    let store = init(root.path());
    let stream = fixture.object_stream;
    let (url, server) = mock_remote_plan(vec![
        (refs_two.clone(), stream.clone()),
        (refs_two, stream),
        (refs_one, Vec::new()),
    ]);
    stdout(&sekai(
        &store,
        &["remote", "add", "origin", "foo/bar", "--remote", &url],
    ));
    stdout(&sekai(&store, &["fetch"]));
    stdout(&sekai(&store, &["log", "origin/dev", "--json"]));

    // Drop `dev` on the remote and prune it locally.
    stdout(&sekai(&store, &["fetch", "--prune", "--json"]));
    server.join().unwrap();
    let log = sekai(&store, &["log", "origin/dev", "--json"]);
    assert_eq!(log.status.code(), Some(1));
    stdout(&sekai(&store, &["log", "origin/main", "--json"]));
}

#[test]
fn dry_run_reports_without_writing_objects_or_refs() {
    let fixture = fixture();
    let refs = format!(
        r#"{{"protocol":2,"refs":[{{"name":"main","commit":"{}","active":true,"created_at_ms":1}}]}}"#,
        fixture.commit
    );
    // Only the advertisement is fetched on a dry run.
    let (url, server) = mock_remote(refs, fixture.object_stream, 1);
    let root = tempdir("fetch-dry-run");
    let store = init(root.path());
    stdout(&sekai(
        &store,
        &["remote", "add", "origin", "foo/bar", "--remote", &url],
    ));

    let output = sekai(&store, &["fetch", "--dry-run", "--json"]);
    let json = serde_json::from_str::<serde_json::Value>(stdout(&output)).unwrap();
    assert_eq!(
        json["result"]["refs"][0]["name"],
        "refs/remotes/origin/main"
    );
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].request_line,
        "GET /v1/repos/foo/bar/info/refs HTTP/1.1"
    );

    // Nothing was written: the ref does not resolve.
    let log = sekai(&store, &["log", "origin/main", "--json"]);
    assert_eq!(log.status.code(), Some(1));
}

#[test]
fn dry_run_rejects_an_unverifiable_fast_forward_update() {
    let fixture = fixture();
    let refs = |commit: CommitId| {
        format!(
            r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{commit}","active":true}}]}}"#
        )
    };
    let root = tempdir("fetch-dry-run-ff");
    let store = init(root.path());
    let (next, _) = commit_record(&[fixture.commit], 1_700_000_000_001, fixture.root);
    let (url, server) = mock_remote_plan(vec![
        (refs(fixture.commit), fixture.object_stream.clone()),
        (refs(fixture.commit), fixture.object_stream),
        (refs(next), Vec::new()),
    ]);
    stdout(&sekai(
        &store,
        &["remote", "add", "origin", "foo/bar", "--remote", &url],
    ));
    stdout(&sekai(&store, &["fetch"]));

    let output = sekai(&store, &["fetch", "--dry-run"]);
    server.join().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("cannot verify fast-forward update"),
        "{stderr}"
    );
    let log = sekai(&store, &["log", "origin/main", "--json"]);
    let log_json: serde_json::Value = serde_json::from_str(stdout(&log)).unwrap();
    assert_eq!(log_json["result"][0]["id"], fixture.commit.to_string());
}

#[test]
fn fetch_discards_unreachable_nodes_and_rejects_later_incomplete_root() {
    let fixture = fixture();
    let missing_dim = [0xCD; 32];
    let mut planted = Vec::new();
    planted.extend_from_slice(&0i32.to_be_bytes());
    planted.extend_from_slice(&missing_dim);
    let mut tagged = b"sekai-root-tree-v1\0".to_vec();
    tagged.extend_from_slice(&planted);
    let planted_hash = hash_bytes(&tagged);

    let mut stream = fixture.object_stream;
    push_record(
        &mut stream,
        &ObjectRecord::Root {
            hash: RootHash::new(planted_hash),
            payload: planted,
        },
    );
    let refs_first = format!(
        r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{commit}","active":true}}]}}"#,
        commit = fixture.commit
    );
    let (child, child_record) = commit_record(
        &[fixture.commit],
        1_700_000_000_001,
        RootHash::new(planted_hash),
    );
    let refs_second = format!(
        r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{child}","active":true}}]}}"#
    );
    let (url, server) = mock_remote_plan(vec![
        (refs_first.clone(), stream.clone()),
        (refs_first, stream),
        (refs_second.clone(), child_record.clone()),
        (refs_second, child_record),
    ]);
    let root = tempdir("fetch-planted-node");
    let store = init(root.path());
    stdout(&sekai(
        &store,
        &["remote", "add", "origin", "foo/bar", "--remote", &url],
    ));
    stdout(&sekai(&store, &["fetch"]));

    let output = sekai(&store, &["fetch"]);
    server.join().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("missing root node"), "{stderr}");
    let log = sekai(&store, &["log", "origin/main", "--json"]);
    let log_json: serde_json::Value = serde_json::from_str(stdout(&log)).unwrap();
    assert_eq!(log_json["result"][0]["id"], fixture.commit.to_string());
}

#[test]
fn prune_preserves_tracking_refs_owned_by_a_longer_remote_name() {
    let fixture = fixture();
    let stream = fixture.object_stream;
    let feature = format!(
        r#"{{"protocol":2,"refs":[{{"name":"refs/heads/feature","commit":"{c}","active":true}}]}}"#,
        c = fixture.commit
    );
    let other = format!(
        r#"{{"protocol":2,"refs":[{{"name":"refs/heads/other","commit":"{c}","active":true}}]}}"#,
        c = fixture.commit
    );
    let (url, server) = mock_remote_plan(vec![
        (feature.clone(), stream.clone()),
        (feature, stream),
        (other, Vec::new()),
    ]);
    let root = tempdir("fetch-slash-remote");
    let store = init(root.path());
    for name in ["hub/main", "hub"] {
        stdout(&sekai(
            &store,
            &["remote", "add", name, "foo/bar", "--remote", &url],
        ));
    }
    stdout(&sekai(&store, &["fetch", "hub/main"]));
    stdout(&sekai(&store, &["fetch", "hub", "--prune"]));
    server.join().unwrap();

    let log = sekai(&store, &["log", "hub/main/feature", "--json"]);
    stdout(&log);
    let log = sekai(&store, &["log", "hub/other", "--json"]);
    stdout(&log);
}

#[test]
fn fetch_all_continues_after_a_failed_remote_and_prints_successes() {
    let fixture = fixture();
    let refs = format!(
        r#"{{"protocol":2,"refs":[{{"name":"refs/heads/main","commit":"{}","active":true}}]}}"#,
        fixture.commit
    );
    let (good_url, server) = mock_remote(refs, fixture.object_stream, 2);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let bad_url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);

    let root = tempdir("fetch-all-partial");
    let store = init(root.path());
    stdout(&sekai(
        &store,
        &["remote", "add", "bad", "foo/bar", "--remote", &bad_url],
    ));
    stdout(&sekai(
        &store,
        &["remote", "add", "good", "foo/bar", "--remote", &good_url],
    ));
    let output = sekai(&store, &["fetch", "--all"]);
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2, "the good remote was still fetched");
    assert_eq!(output.status.code(), Some(1));
    let out_text = String::from_utf8_lossy(&output.stdout);
    assert!(out_text.contains("From "), "{out_text}");
    assert!(out_text.contains("good/main"), "{out_text}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("fetch from remote bad failed"), "{stderr}");
    let log = sekai(&store, &["log", "good/main", "--json"]);
    stdout(&log);
}

#[test]
fn fetch_rejects_merge_commits_without_panicking() {
    let fixture = fixture();
    let left = CommitId([1; 32]);
    let right = CommitId([2; 32]);
    let (merge, merge_record) = commit_record(&[left, right], 1_700_000_000_001, fixture.root);
    let refs =
        format!(r#"{{"protocol":2,"refs":[{{"name":"main","commit":"{merge}","active":true}}]}}"#);
    let (url, server) = mock_remote(refs, merge_record, 2);
    let root = tempdir("fetch-merge");
    let store = init(root.path());
    stdout(&sekai(
        &store,
        &["remote", "add", "origin", "foo/bar", "--remote", &url],
    ));

    let output = sekai(&store, &["fetch"]);
    server.join().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("multiple parents") && stderr.contains("merge commits are not supported"),
        "{stderr}"
    );
    let log = sekai(&store, &["log", "origin/main", "--json"]);
    assert_eq!(log.status.code(), Some(1));
}
