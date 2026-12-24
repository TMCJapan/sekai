//! `sekai clone` run as a process against a local mock remote, checking the
//! initialized store, registered remote, refs, and checked-out world.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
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

fn sekai(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sekai"))
        .args(["--color", "never"])
        .args(args)
        .output()
        .unwrap()
}

fn sekai_in(cwd: impl AsRef<Path>, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sekai"))
        .current_dir(cwd)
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

fn mock_remote(
    refs: String,
    stream_payload: Vec<u8>,
    requests_count: usize,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let plan = vec![(refs, stream_payload); requests_count];
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut requests = Vec::new();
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
            requests.push(request_line.trim().to_owned());
        }
        requests
    });
    (url, handle)
}

#[test]
fn clones_active_branch_into_default_store_and_checks_out_world() {
    let fixture = fixture();
    let refs = format!(
        r#"{{"protocol":2,"repository":"foo/bar","schema_version":8,"hash":"blake3-256","active":"main","refs":[{{"name":"refs/heads/main","commit":"{}","active":true,"created_at_ms":1}}],"capabilities":[]}}"#,
        fixture.commit
    );
    let (url, server) = mock_remote(refs, fixture.object_stream.clone(), 2);
    let root = tempdir("clone");
    let dest = root.path().join("world");

    let output = sekai(&[
        "clone",
        &format!("{url}/v1/repos/foo/bar"),
        dest.to_str().unwrap(),
        "--json",
    ]);
    let result = json(&output);
    assert_eq!(result["command"], "clone");
    assert_eq!(result["status"], "ok");
    assert_eq!(result["result"]["remote"], "origin");
    assert_eq!(result["result"]["repo"], "foo/bar");
    assert_eq!(result["result"]["base_uri"], url);
    assert_eq!(result["result"]["branch"], "refs/heads/main");
    assert_eq!(result["result"]["commit"], fixture.commit.to_string());
    assert_eq!(result["result"]["checked_out"], true);
    assert_eq!(result["result"]["files_written"], 1);
    assert!(dest.join("region/r.1.1.mca").is_file());
    assert!(dest.join(".sekai/version").is_file());

    let requests = server.join().unwrap();
    assert_eq!(
        requests,
        [
            "GET /v1/repos/foo/bar/info/refs HTTP/1.1",
            "POST /v1/repos/foo/bar/fetch HTTP/1.1",
        ]
    );

    // Inside the clone directory the default --store resolves to the
    // created `.sekai`, the remote is recorded, and HEAD sits on main.
    assert_eq!(
        json(&sekai_in(&dest, &["remote", "list", "--json"]))["result"],
        serde_json::json!([{
            "name": "origin",
            "repo": "foo/bar",
            "base_uri": url,
        }])
    );
    assert_eq!(
        json(&sekai_in(&dest, &["branch", "--json"]))["result"],
        serde_json::json!([{
            "name": "refs/heads/main",
            "commit": fixture.commit.to_string(),
            "head": true,
        }])
    );
    let log = json(&sekai_in(&dest, &["log", "--json"]));
    assert_eq!(log["result"][0]["id"], fixture.commit.to_string());
    let refs = json(&sekai_in(&dest, &["log", "origin/main", "--json"]));
    assert_eq!(refs["result"][0]["id"], fixture.commit.to_string());
}

#[test]
fn default_directory_and_origin_name_follow_git() {
    let fixture = fixture();
    let refs = format!(
        r#"{{"protocol":2,"active":"main","refs":[{{"name":"refs/heads/main","commit":"{}","active":true}}]}}"#,
        fixture.commit
    );
    let (url, server) = mock_remote(refs, fixture.object_stream, 2);
    let root = tempdir("clone-default-dir");
    let source = format!("{url}/v1/repos/foo/bar");

    stdout(&sekai_in(
        root.path(),
        &["clone", &source, "-o", "upstream", "--no-checkout"],
    ));
    server.join().unwrap();
    let dest = root.path().join("bar");
    assert!(dest.join(".sekai/version").is_file());
    assert!(!dest.join("region").exists());
    assert_eq!(
        json(&sekai_in(&dest, &["branch", "--json"]))["result"],
        serde_json::json!([{
            "name": "refs/heads/main",
            "commit": fixture.commit.to_string(),
            "head": true,
        }])
    );
    assert_eq!(
        json(&sekai_in(&dest, &["log", "upstream/main", "--json"]))["result"][0]["id"],
        fixture.commit.to_string()
    );
}

#[test]
fn branch_option_checks_out_the_named_branch() {
    let fixture = fixture();
    let (dev, dev_record) = commit_record(&[fixture.commit], 1_700_000_000_001, fixture.root);
    let refs = format!(
        r#"{{"protocol":2,"active":"main","refs":[{{"name":"refs/heads/main","commit":"{}","active":true}},{{"name":"refs/heads/dev","commit":"{dev}"}}]}}"#,
        fixture.commit
    );
    let mut stream = fixture.object_stream;
    stream.extend(dev_record);
    let (url, server) = mock_remote(refs, stream, 2);
    let root = tempdir("clone-branch");
    let dest = root.path().join("world");

    stdout(&sekai(&[
        "clone",
        &format!("{url}/v1/repos/foo/bar"),
        dest.to_str().unwrap(),
        "--branch",
        "dev",
    ]));
    server.join().unwrap();
    assert_eq!(
        json(&sekai_in(&dest, &["branch", "--json"]))["result"],
        serde_json::json!([
            {"name": "refs/heads/dev", "commit": dev.to_string(), "head": true},
        ])
    );
    assert_eq!(
        json(&sekai_in(&dest, &["log", "origin/main", "--json"]))["result"][0]["id"],
        fixture.commit.to_string()
    );
    assert_eq!(
        json(&sekai_in(&dest, &["log", "--json"]))["result"][0]["id"],
        dev.to_string()
    );
}

#[test]
fn refuses_non_empty_destination_before_contacting_the_remote() {
    let root = tempdir("clone-existing");
    let dest = root.path().join("world");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("keep.txt"), "keep").unwrap();

    let output = sekai(&[
        "clone",
        "http://127.0.0.1:9/v1/repos/foo/bar",
        dest.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("already exists and is not an empty directory"),
        "{stderr}"
    );
    assert!(dest.join("keep.txt").is_file());
    assert!(!dest.join(".sekai").exists());
}

#[test]
fn rejects_malformed_repository_urls_at_parse_time() {
    for source in [
        "ftp://host/v1/repos/foo/bar",
        "https://host/foo/bar",
        "https://host/v1/repos/foo",
        "https://host/v1/repos/foo/bar/baz",
    ] {
        let output = sekai(&["clone", source]);
        assert_eq!(output.status.code(), Some(2), "{source}");
    }
}

#[test]
fn cleanup_leaves_no_directory_when_fetch_fails() {
    let fixture = fixture();
    // Advertise the commit but answer fetch with an empty stream: closure
    // validation fails after the store was created.
    let refs = format!(
        r#"{{"protocol":2,"active":"main","refs":[{{"name":"refs/heads/main","commit":"{}","active":true}}]}}"#,
        fixture.commit
    );
    let (url, server) = mock_remote(refs, Vec::new(), 2);
    let root = tempdir("clone-cleanup");
    let dest = root.path().join("world");
    let output = sekai(&[
        "clone",
        &format!("{url}/v1/repos/foo/bar"),
        dest.to_str().unwrap(),
    ]);
    server.join().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(!dest.exists());
}

#[test]
fn cleanup_removes_a_pre_existing_empty_explicit_store_on_failure() {
    let fixture = fixture();
    let refs = format!(
        r#"{{"protocol":2,"active":"main","refs":[{{"name":"refs/heads/main","commit":"{}","active":true}}]}}"#,
        fixture.commit
    );
    let (url, server) = mock_remote(refs, Vec::new(), 2);
    let root = tempdir("clone-cleanup-store");
    let dest = root.path().join("world");
    let store = root.path().join("store");
    std::fs::create_dir_all(&store).unwrap();
    let output = sekai(&[
        "--store",
        store.to_str().unwrap(),
        "clone",
        &format!("{url}/v1/repos/foo/bar"),
        dest.to_str().unwrap(),
    ]);
    server.join().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(!store.exists());
    assert!(!dest.exists());
}

#[test]
fn equivalent_default_store_spelling_stays_inside_the_destination() {
    let fixture = fixture();
    let refs = format!(
        r#"{{"protocol":2,"active":"main","refs":[{{"name":"refs/heads/main","commit":"{}","active":true}}]}}"#,
        fixture.commit
    );
    let (url, server) = mock_remote(refs, fixture.object_stream, 2);
    let root = tempdir("clone-default-store-spelling");
    let source = format!("{url}/v1/repos/foo/bar");

    stdout(&sekai_in(
        root.path(),
        &["clone", &source, "--store", "./.sekai/", "--no-checkout"],
    ));
    server.join().unwrap();
    let dest = root.path().join("bar");
    assert!(dest.join(".sekai/version").is_file());
    assert!(!root.path().join(".sekai").exists());
}

#[test]
fn empty_remote_human_output_includes_timing() {
    let (url, server) = mock_remote(r#"{"protocol":2,"refs":[]}"#.to_owned(), Vec::new(), 1);
    let root = tempdir("clone-empty-timing");
    let dest = root.path().join("world");

    let output = sekai(&[
        "clone",
        &format!("{url}/v1/repos/foo/bar"),
        dest.to_str().unwrap(),
        "--timing",
    ]);
    let out = stdout(&output);
    server.join().unwrap();
    assert!(out.contains("Cloned empty repository into"), "{out}");
    assert!(out.contains("timing total="), "{out}");
}

#[test]
fn bare_address_with_remote_base_registers_the_same_remote() {
    let fixture = fixture();
    let refs = format!(
        r#"{{"protocol":2,"active":"main","refs":[{{"name":"refs/heads/main","commit":"{}","active":true}}]}}"#,
        fixture.commit
    );
    let (url, server) = mock_remote(refs, fixture.object_stream, 2);
    let root = tempdir("clone-address");
    let dest = root.path().join("world");
    let store = root.path().join("store");

    stdout(&sekai(&[
        "--store",
        store.to_str().unwrap(),
        "clone",
        "foo/bar",
        "--remote",
        &url,
        dest.to_str().unwrap(),
        "--no-checkout",
    ]));
    server.join().unwrap();
    assert!(store.join("version").is_file());
    assert!(!dest.join(".sekai").exists());
    assert_eq!(
        json(&sekai(&[
            "--store",
            store.to_str().unwrap(),
            "branch",
            "--json",
        ]))["result"][0]["commit"],
        fixture.commit.to_string()
    );
}
