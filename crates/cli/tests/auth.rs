//! `sekai auth login`, `sekai auth status`, and `sekai auth logout` run as a
//! process against a local mock remote or an isolated credential file, so
//! stdout, stderr, and the exit code are what a script sees. The login
//! success path ends in the OS keyring and is covered by the command's unit
//! tests against the in-memory fake; every remote flow here stops before the
//! keyring.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// A scripted mock remote: answers each connection with the next
/// (status, body) pair. Returns its base URL and the request-count handle.
fn mock_remote(responses: Vec<(u16, &'static str)>) -> (String, std::thread::JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let mut served = 0;
        for (status, body) in responses {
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
            // Accepted sockets inherit the listener's nonblocking mode on some platforms.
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
            let mut request_body = vec![0u8; content_length];
            reader.read_exact(&mut request_body).unwrap();
            let response = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let mut stream = stream;
            stream.write_all(response.as_bytes()).unwrap();
            stream.flush().unwrap();
            served += 1;
        }
        served
    });
    (url, handle)
}

fn sekai(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sekai"))
        .args(["--color", "never"])
        .args(args)
        .output()
        .unwrap()
}

/// Run the binary with an isolated credential-config root, so a status read
/// never sees or writes the developer's real fallback file. The OS keyring
/// is still consulted first but has no entry for the test's random remote,
/// so a `NoEntry` answer falls back to this file.
fn sekai_with_config(args: &[&str], config_home: impl AsRef<Path>) -> Output {
    let config_home = config_home.as_ref();
    let mut command = Command::new(env!("CARGO_BIN_EXE_sekai"));
    command.args(["--color", "never"]).args(args);
    #[cfg(windows)]
    command.env("APPDATA", config_home);
    #[cfg(target_os = "macos")]
    command.env("HOME", config_home);
    #[cfg(not(any(windows, target_os = "macos")))]
    command.env("XDG_CONFIG_HOME", config_home);
    command.output().unwrap()
}

/// The fallback credential file under a test config root, mirroring the
/// platform-specific layout of `sekai-credential-local`.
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

/// The canonical credential key for a remote URL.
fn credential_key(remote: &str) -> String {
    sekai_credential_local::remote_key(&reqwest::Url::parse(remote).unwrap())
}

/// Install one credential in the fallback file, as a previous login would.
fn store_credential(
    config_home: impl AsRef<Path>,
    remote: &str,
    display_name: &str,
    expires_at_ms: i64,
) {
    let path = fallback_file(config_home);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let credential = serde_json::json!({
        "token": "session-token",
        "expires_at_ms": expires_at_ms,
        "display_name": display_name,
    });
    let mut credentials = std::collections::BTreeMap::new();
    credentials.insert(credential_key(remote), credential);
    std::fs::write(&path, serde_json::to_vec(&credentials).unwrap()).unwrap();
}

/// A remote URL no test can have stored a credential for.
fn unused_remote() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    url
}

/// A timestamp comfortably after any run of this suite (2096).
const FUTURE_MS: i64 = 4_000_000_000_000;
/// 2020-09-13: before any run of this suite.
const PAST_MS: i64 = 1_600_000_000_000;

const START_BODY: &str = r#"{"deviceCode":"device-secret","userCode":"BCDF-GHJK","verificationUri":"http://127.0.0.1/device","verificationUriComplete":"http://127.0.0.1/device?user_code=BCDF-GHJK","expiresIn":600,"interval":0}"#;

#[test]
fn usage_errors_exit_two() {
    for args in [
        // The remote is required.
        vec!["auth", "login"],
        vec!["auth", "status"],
        vec!["auth", "logout"],
        // Only http(s) names a sekai API server.
        vec!["auth", "login", "--remote", "ftp://localhost"],
        vec!["auth", "login", "--remote", "not a url"],
        vec!["auth", "status", "--remote", "ftp://localhost"],
        vec!["auth", "logout", "--remote", "ftp://localhost"],
        // Unknown operations stay usage errors.
        vec!["auth"],
    ] {
        let output = sekai(&args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn status_reports_a_stored_credential() {
    let config = tempfile::tempdir().unwrap();
    let remote = unused_remote();
    store_credential(config.path(), &remote, "topi", FUTURE_MS);
    let output = sekai_with_config(&["auth", "status", "--remote", &remote], config.path());
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let key = credential_key(&remote);
    assert!(
        stdout.contains(&format!("✓ Logged in to {key} account topi (file)")),
        "{stdout}"
    );
    assert!(stdout.contains("Expires at: "), "{stdout}");
    assert!(output.stderr.is_empty(), "{stdout}");
}

#[test]
fn status_json_reports_the_stored_credential() {
    let config = tempfile::tempdir().unwrap();
    let remote = unused_remote();
    store_credential(config.path(), &remote, "topi", FUTURE_MS);
    let output = sekai_with_config(
        &["auth", "status", "--remote", &remote, "--json"],
        config.path(),
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["command"], "auth");
    assert_eq!(envelope["status"], "ok");
    let key = credential_key(&remote);
    assert_eq!(envelope["result"]["remote"].as_str(), Some(key.as_str()));
    assert_eq!(envelope["result"]["display_name"], "topi");
    assert_eq!(envelope["result"]["expires_at_ms"], FUTURE_MS);
    assert_eq!(envelope["result"]["backend"], "file");
}

#[test]
fn status_without_a_credential_fails_with_an_error_envelope() {
    let config = tempfile::tempdir().unwrap();
    let remote = unused_remote();
    let output = sekai_with_config(
        &["auth", "status", "--remote", &remote, "--json"],
        config.path(),
    );
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["command"], "auth");
    assert_eq!(envelope["status"], "error");
    let error = envelope["error"].as_str().unwrap();
    assert!(error.contains("not logged in"), "{error}");
    assert!(error.contains("sekai auth login"), "{error}");
}

#[test]
fn status_reports_an_expired_credential() {
    let config = tempfile::tempdir().unwrap();
    let remote = unused_remote();
    store_credential(config.path(), &remote, "topi", PAST_MS);
    let output = sekai_with_config(
        &["auth", "status", "--remote", &remote, "--json"],
        config.path(),
    );
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["status"], "error");
    let error = envelope["error"].as_str().unwrap();
    assert!(error.contains("expired"), "{error}");
    assert!(error.contains("sekai auth login"), "{error}");
}

#[test]
fn logout_removes_the_stored_credential() {
    let config = tempfile::tempdir().unwrap();
    let remote = unused_remote();
    store_credential(config.path(), &remote, "topi", FUTURE_MS);
    let key = credential_key(&remote);
    let output = sekai_with_config(&["auth", "logout", "--remote", &remote], config.path());
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(&format!("Logged out of {key}")), "{stdout}");
    assert!(output.stderr.is_empty(), "{stdout}");

    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fallback_file(config.path())).unwrap()).unwrap();
    assert!(stored.get(&key).is_none(), "{stored}");
}

#[test]
fn logout_json_removes_the_stored_credential() {
    let config = tempfile::tempdir().unwrap();
    let remote = unused_remote();
    store_credential(config.path(), &remote, "topi", FUTURE_MS);
    let key = credential_key(&remote);
    let output = sekai_with_config(
        &["auth", "logout", "--remote", &remote, "--json"],
        config.path(),
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["command"], "auth");
    assert_eq!(envelope["status"], "ok");
    assert_eq!(envelope["result"]["remote"].as_str(), Some(key.as_str()));

    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fallback_file(config.path())).unwrap()).unwrap();
    assert!(stored.get(&key).is_none(), "{stored}");
}

#[test]
fn logout_without_a_credential_fails_with_an_error_envelope() {
    let config = tempfile::tempdir().unwrap();
    let remote = unused_remote();
    let output = sekai_with_config(
        &["auth", "logout", "--remote", &remote, "--json"],
        config.path(),
    );
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["command"], "auth");
    assert_eq!(envelope["status"], "error");
    assert!(
        envelope["error"]
            .as_str()
            .unwrap()
            .contains("not logged in"),
        "{}",
        envelope["error"]
    );
}

#[test]
fn an_unreachable_remote_fails_with_an_error_envelope() {
    // Bind then drop: the port is almost certainly closed again.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let output = sekai(&["auth", "login", "--remote", &url, "--no-browser", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["command"], "auth");
    assert_eq!(envelope["status"], "error");
    assert!(
        envelope["error"]
            .as_str()
            .unwrap()
            .contains("failed to reach"),
        "{}",
        envelope["error"]
    );
}

#[test]
fn a_refused_start_fails_with_an_error_envelope() {
    let (url, server) = mock_remote(vec![(503, r#"{"error":"busy"}"#)]);
    let output = sekai(&["auth", "login", "--remote", &url, "--no-browser", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["command"], "auth");
    assert_eq!(envelope["status"], "error");
    let error = envelope["error"].as_str().unwrap();
    assert!(error.contains("HTTP 503"), "{error}");
    assert!(error.contains("busy"), "{error}");
    assert_eq!(server.join().unwrap(), 1);
}

#[test]
fn an_expired_flow_fails_with_an_error_envelope() {
    let (url, server) = mock_remote(vec![
        (200, START_BODY),
        (400, r#"{"error":"expired_token"}"#),
    ]);
    let output = sekai(&["auth", "login", "--remote", &url, "--no-browser", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["command"], "auth");
    assert_eq!(envelope["status"], "error");
    assert!(
        envelope["error"].as_str().unwrap().contains("expired"),
        "{}",
        envelope["error"]
    );
    assert_eq!(server.join().unwrap(), 2);
}

#[test]
fn an_unknown_flow_fails_with_an_error_envelope() {
    let (url, server) = mock_remote(vec![(200, START_BODY), (404, r#"{"error":"not_found"}"#)]);
    let output = sekai(&["auth", "login", "--remote", &url, "--no-browser", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let envelope: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = envelope["error"].as_str().unwrap();
    assert!(error.contains("no longer valid"), "{error}");
    assert_eq!(server.join().unwrap(), 2);
}

#[test]
fn json_mode_keeps_stdout_a_single_document() {
    let (url, server) = mock_remote(vec![
        (200, START_BODY),
        (400, r#"{"error":"expired_token"}"#),
    ]);
    let output = sekai(&["auth", "login", "--remote", &url, "--no-browser", "--json"]);
    // The instructions reach the human on stderr; stdout stays one JSON
    // document even though the flow failed.
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("One-time code: BCDF-GHJK"), "{stderr}");
    assert!(
        stderr.contains("http://127.0.0.1/device?user_code=BCDF-GHJK"),
        "{stderr}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    let _: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    server.join().unwrap();
}

#[test]
fn human_mode_prints_the_code_and_the_approval_url() {
    let (url, server) = mock_remote(vec![
        (200, START_BODY),
        (400, r#"{"error":"expired_token"}"#),
    ]);
    let output = sekai(&["auth", "login", "--remote", &url, "--no-browser"]);
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("One-time code: BCDF-GHJK"), "{stdout}");
    assert!(
        stdout.contains("Open http://127.0.0.1/device?user_code=BCDF-GHJK in your browser"),
        "{stdout}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("error:"), "{stderr}");
    server.join().unwrap();
}
