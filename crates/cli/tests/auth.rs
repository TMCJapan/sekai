//! `sekai auth` run as a process against a local mock remote, plus the
//! bearer token repository commands reuse afterwards.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// One captured HTTP request: the request line, headers, and body.
struct Captured {
    request_line: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Captured {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn body(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }
}

/// A mock remote: accepts one connection per response and answers in order.
/// Returns its base URL and the capture handle.
fn mock_remote(responses: Vec<(u16, &'static str)>) -> (String, JoinHandle<Vec<Captured>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let mut captures = Vec::new();
        for (status, response_body) in responses {
            // A deadline keeps a buggy client from hanging the suite.
            listener.set_nonblocking(true).unwrap();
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
            // Accepted sockets inherit non-blocking mode on macOS and Windows.
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut content_length = 0usize;
            let mut headers = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line == "\n" {
                    break;
                }
                let (name, value) = line.split_once(':').unwrap();
                let name = name.trim().to_owned();
                let value = value.trim().to_owned();
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.parse().unwrap();
                }
                headers.push((name, value));
            }
            let mut body = vec![0u8; content_length];
            reader.read_exact(&mut body).unwrap();

            let response = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                response_body.len()
            );
            let mut stream = stream;
            stream.write_all(response.as_bytes()).unwrap();
            stream.flush().unwrap();

            captures.push(Captured {
                request_line: request_line.trim().to_owned(),
                headers,
                body,
            });
        }
        captures
    });
    (url, handle)
}

/// Run the binary with the given stdin from an empty working directory, so
/// a real `.sekai` in the repository cannot leak into a test.
fn sekai(args: &[&str], stdin: &[u8]) -> Output {
    let cwd = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_sekai"))
        .args(["--color", "never"])
        .args(args)
        .current_dir(cwd.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sekai");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(stdin)
        .expect("write stdin");
    child.wait_with_output().expect("wait for sekai")
}

fn stdout(output: &Output) -> &str {
    assert!(
        output.status.success(),
        "sekai failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::str::from_utf8(&output.stdout).unwrap()
}

fn tempdir(name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let guard = tempfile::Builder::new()
        .prefix(&format!("sekai-cli-{name}-"))
        .tempdir()
        .unwrap();
    let path = guard.path().to_path_buf();
    (guard, path)
}

/// An initialized store in `root`, returned as the `--store` argument.
fn init_store(root: impl AsRef<Path>) -> String {
    let store = root.as_ref().join("store");
    let store = store.to_str().expect("temporary store path is UTF-8");
    let output = sekai(&["--store", store, "init"], b"");
    assert!(
        output.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    store.to_owned()
}

fn config_path(root: impl AsRef<Path>) -> std::path::PathBuf {
    root.as_ref().join("store/config.toml")
}

#[test]
fn logs_in_with_a_token_from_stdin() {
    let (_guard, root) = tempdir("auth-login");
    let store = init_store(&root);
    let (url, server) = mock_remote(vec![(
        200,
        r#"{"id":"user-1","display_name":"Alice","avatar_url":null}"#,
    )]);
    let output = sekai(
        &[
            "--store",
            &store,
            "auth",
            "login",
            "--with-token",
            "--remote",
            &url,
            "--json",
        ],
        b"session-token-secret\n",
    );
    assert_eq!(
        stdout(&output),
        format!(
            "{{\"command\":\"auth\",\"status\":\"ok\",\"result\":{{\"remote\":\"{url}\",\"user\":{{\"id\":\"user-1\",\"display_name\":\"Alice\",\"avatar_url\":null}}}}}}\n"
        )
    );
    let captured = server.join().unwrap();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].request_line, "GET /v1/auth/me HTTP/1.1");
    assert_eq!(
        captured[0].header("authorization"),
        Some("Bearer session-token-secret")
    );

    let config = std::fs::read_to_string(config_path(&root)).unwrap();
    assert_eq!(
        config,
        format!("[credentials.\"{url}\"]\ntoken = \"session-token-secret\"\nuser = \"Alice\"\n")
    );
}

#[test]
fn reports_the_signed_in_account() {
    let (_guard, root) = tempdir("auth-human");
    let store = init_store(&root);
    let (url, server) = mock_remote(vec![(
        200,
        r#"{"id":"user-1","display_name":"Alice","avatar_url":null}"#,
    )]);
    let output = sekai(
        &[
            "--store",
            &store,
            "auth",
            "login",
            "--with-token",
            "--remote",
            &url,
        ],
        b"session-token-secret",
    );
    assert_eq!(stdout(&output), format!("Logged in to {url} as Alice\n"));
    server.join().unwrap();
}

#[test]
fn an_invalid_token_stores_nothing() {
    let (_guard, root) = tempdir("auth-invalid");
    let store = init_store(&root);
    let (url, server) = mock_remote(vec![(
        401,
        r#"{"code":"unauthorized","message":"missing or invalid bearer token"}"#,
    )]);
    let output = sekai(
        &[
            "--store",
            &store,
            "auth",
            "login",
            "--with-token",
            "--remote",
            &url,
            "--json",
        ],
        b"bad-session-token\n",
    );
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["command"], "auth");
    assert_eq!(envelope["status"], "error");
    let error = envelope["error"].as_str().unwrap();
    assert!(error.contains("HTTP 401"), "{error}");
    assert!(error.contains("unauthorized"), "{error}");
    assert!(!config_path(&root).exists());
    server.join().unwrap();
}

#[test]
fn login_requires_an_initialized_store() {
    let (_guard, root) = tempdir("auth-no-store");
    let missing = root.join("missing-store");
    let missing = missing.to_str().unwrap();
    // Port 9 is closed: a request here would fail with a network error
    // instead of the store error.
    let output = sekai(
        &[
            "--store",
            missing,
            "auth",
            "login",
            "--with-token",
            "--remote",
            "http://127.0.0.1:9",
            "--json",
        ],
        b"session-token-secret\n",
    );
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = envelope["error"].as_str().unwrap();
    assert!(error.contains("missing"), "{error}");
    assert!(error.contains("sekai init"), "{error}");
    assert!(!root.join("missing-store").exists());
}

#[test]
fn rejects_empty_stdin_before_any_request() {
    let (_guard, root) = tempdir("auth-empty");
    let store = init_store(&root);
    // Port 9 is closed: reaching the network here would fail differently.
    let output = sekai(
        &[
            "--store",
            &store,
            "auth",
            "login",
            "--with-token",
            "--remote",
            "http://127.0.0.1:9",
            "--json",
        ],
        b"\n",
    );
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = envelope["error"].as_str().unwrap();
    assert!(error.contains("no token on standard input"), "{error}");
    assert!(!config_path(&root).exists());
}

#[test]
fn login_without_with_token_requires_the_flag() {
    let (_guard, root) = tempdir("auth-interactive");
    let output = sekai(
        &["auth", "login", "--remote", "http://127.0.0.1:9", "--json"],
        b"",
    );
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = envelope["error"].as_str().unwrap();
    assert!(error.contains("interactive sign-in"), "{error}");
    assert!(!config_path(&root).exists());
}

#[test]
fn logout_forgets_the_stored_credential() {
    let (_guard, root) = tempdir("auth-logout");
    let store = init_store(&root);
    let (url, server) = mock_remote(vec![(
        200,
        r#"{"id":"user-1","display_name":"Alice","avatar_url":null}"#,
    )]);
    let login = sekai(
        &[
            "--store",
            &store,
            "auth",
            "login",
            "--with-token",
            "--remote",
            &url,
            "--json",
        ],
        b"session-token-secret\n",
    );
    stdout(&login);
    server.join().unwrap();
    assert!(
        std::fs::read_to_string(config_path(&root))
            .unwrap()
            .contains(&url)
    );

    let output = sekai(
        &[
            "--store", &store, "auth", "logout", "--remote", &url, "--json",
        ],
        b"",
    );
    assert_eq!(
        stdout(&output),
        format!("{{\"command\":\"auth\",\"status\":\"ok\",\"result\":{{\"remote\":\"{url}\"}}}}\n")
    );
    let config = std::fs::read_to_string(config_path(&root)).unwrap();
    assert!(!config.contains(&url), "{config}");
    assert!(!config.contains("session-token-secret"), "{config}");

    let output = sekai(
        &[
            "--store", &store, "auth", "logout", "--remote", &url, "--json",
        ],
        b"",
    );
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = envelope["error"].as_str().unwrap();
    assert!(error.contains("no stored credentials"), "{error}");
}

#[test]
fn repository_commands_send_the_stored_bearer() {
    let (_guard, root) = tempdir("auth-repo");
    let store = init_store(&root);
    let (url, server) = mock_remote(vec![
        (
            200,
            r#"{"id":"user-1","display_name":"Alice","avatar_url":null}"#,
        ),
        (
            201,
            r#"{"organization":"my-org","name":"my-project","description":null,"created":true}"#,
        ),
    ]);
    let login = sekai(
        &[
            "--store",
            &store,
            "auth",
            "login",
            "--with-token",
            "--remote",
            &url,
            "--json",
        ],
        b"session-token-secret\n",
    );
    stdout(&login);

    let output = sekai(
        &[
            "--store",
            &store,
            "repo",
            "create",
            "my-org/my-project",
            "--remote",
            &url,
            "--json",
        ],
        b"",
    );
    assert_eq!(
        stdout(&output),
        "{\"command\":\"repo\",\"status\":\"ok\",\"result\":{\"organization\":\"my-org\",\"name\":\"my-project\",\"description\":null,\"created\":true}}\n"
    );

    let captured = server.join().unwrap();
    assert_eq!(captured.len(), 2);
    assert_eq!(captured[1].request_line, "POST /v1/repos HTTP/1.1");
    assert_eq!(
        captured[1].header("authorization"),
        Some("Bearer session-token-secret")
    );
    assert_eq!(
        captured[1].body(),
        r#"{"organization":"my-org","name":"my-project"}"#
    );
}

#[test]
fn usage_errors_exit_two() {
    for args in [
        vec!["auth", "login", "--with-token"],
        vec![
            "auth",
            "login",
            "--with-token",
            "--remote",
            "ftp://localhost",
        ],
        vec!["auth", "logout"],
    ] {
        let output = sekai(&args, b"");
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
}
