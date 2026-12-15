//! `auth` execution: the device flow behind `auth login`, the local
//! credential report behind `auth status`, the removal behind `auth logout`,
//! and their output.
//!
//! The CLI starts a flow, shows the one-time code, and polls while the user
//! approves in the browser; the granted session credential is stored per
//! remote base URL through `sekai-credential-local`. `auth status` reads the
//! stored credential back without contacting the remote, and `auth logout`
//! removes it just as locally.

use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use reqwest::Url;
use sekai_credential_local::{Backend, Credential};
use sekai_platform::time::Clock as _;
use serde::{Deserialize, Serialize};

use crate::cli::AuthCommand;
use crate::commands::format_time_ms;
use crate::envelope::envelope_ok;
use crate::style::Styler;
use crate::time::OsTime;
use sekai_remote_client_local::{endpoint, http_client};

pub async fn run(action: &AuthCommand, style: Styler) -> anyhow::Result<()> {
    match action {
        AuthCommand::Login {
            remote,
            no_browser,
            json,
        } => login(remote, *no_browser, *json, style).await,
        AuthCommand::Status { remote, json } => status(remote, *json, style).await,
        AuthCommand::Logout { remote, json } => logout(remote, *json, style).await,
    }
}

async fn login(remote: &Url, no_browser: bool, json: bool, style: Styler) -> anyhow::Result<()> {
    let remote_name = sekai_credential_local::remote_key(remote);
    let client = http_client()?;
    let start = start_flow(&client, remote).await?;

    // The instructions must reach the human even in JSON mode, so they go
    // to stderr there; stdout stays exactly one JSON document.
    let instruction = format!(
        "One-time code: {}\n{}\nWaiting for approval (expires in {} min)...",
        style.bold(&start.user_code),
        if no_browser {
            format!(
                "Open {} in your browser and approve the sign-in.",
                start.verification_uri_complete
            )
        } else {
            format!(
                "Opening {} in your browser...",
                start.verification_uri_complete
            )
        },
        start.expires_in / 60,
    );
    if json {
        eprintln!("{instruction}");
    } else {
        println!("{instruction}");
    }
    if !no_browser {
        open_browser(&start.verification_uri_complete);
    }

    let granted = wait_for_approval(&client, remote, &start).await?;
    let expires_at_ms = granted
        .expires_at
        .parse::<jiff::Timestamp>()
        .with_context(|| {
            format!(
                "auth login got an unreadable expiry {:?}",
                granted.expires_at
            )
        })?
        .as_millisecond();
    let credential = Credential {
        token: granted.token,
        expires_at_ms,
        display_name: granted.user.display_name.clone(),
    };
    // The keyring is synchronous, and on Linux its Secret Service backend
    // must not run on a tokio worker thread (keyring-rs issue #132).
    let save_remote = remote.clone();
    let backend = tokio::task::spawn_blocking(move || {
        sekai_credential_local::save(&save_remote, &credential)
    })
    .await
    .context("the credential save task failed")?
    .with_context(|| format!("failed to store the credential for {remote}"))?;
    if backend == Backend::File {
        let path = sekai_credential_local::fallback_path()
            .context("failed to locate the fallback credential file")?;
        eprintln!(
            "warning: could not use the OS keyring; stored the credential in {} (owner-only)",
            path.display()
        );
    }

    if json {
        println!(
            "{}",
            envelope_ok(
                "auth",
                &LoginRecord {
                    remote: &remote_name,
                    display_name: &granted.user.display_name,
                    expires_at_ms,
                },
            )?
        );
    } else {
        println!(
            "Logged in as {} on {}",
            style.bold(&granted.user.display_name),
            remote_name
        );
    }
    Ok(())
}

/// Report the credential stored for `remote` without contacting it. The
/// keyring is synchronous, so the read hops to a blocking thread for the
/// same reason the save does.
async fn status(remote: &Url, json: bool, style: Styler) -> anyhow::Result<()> {
    let remote_name = sekai_credential_local::remote_key(remote);
    let read_remote = remote.clone();
    let stored = tokio::task::spawn_blocking(move || {
        sekai_credential_local::load_with_backend(&read_remote)
    })
    .await
    .context("the credential read task failed")?
    .with_context(|| format!("failed to read the credential for {remote_name}"))?;
    let Some(stored) = stored else {
        bail!("not logged in to {remote_name}; run `sekai auth login --remote {remote_name}`");
    };
    let now_ms = OsTime
        .now_ms()
        .and_then(|millis| i64::try_from(millis).ok())
        .context("the system clock is unreadable")?;
    if stored.credential.expires_at_ms <= now_ms {
        bail!(
            "the stored credential for {remote_name} expired at {}; \
             run `sekai auth login --remote {remote_name}` again",
            format_time_ms(stored.credential.expires_at_ms)
        );
    }

    let backend = backend_label(stored.backend);
    if json {
        println!(
            "{}",
            envelope_ok(
                "auth",
                &StatusRecord {
                    remote: &remote_name,
                    display_name: &stored.credential.display_name,
                    expires_at_ms: stored.credential.expires_at_ms,
                    backend,
                },
            )?
        );
    } else {
        println!(
            "{}",
            render_status(
                &remote_name,
                &stored.credential.display_name,
                stored.credential.expires_at_ms,
                backend,
                style,
            )
        );
    }
    Ok(())
}

/// Remove the credential stored for `remote`. The keyring is synchronous,
/// so the delete hops to a blocking thread for the same reason the save and
/// the status read do. The remote session itself is not revoked: it stays
/// valid until it expires or is revoked from the account page.
async fn logout(remote: &Url, json: bool, style: Styler) -> anyhow::Result<()> {
    let remote_name = sekai_credential_local::remote_key(remote);
    let delete_remote = remote.clone();
    let removed =
        tokio::task::spawn_blocking(move || sekai_credential_local::delete(&delete_remote))
            .await
            .context("the credential delete task failed")?
            .with_context(|| format!("failed to remove the credential for {remote_name}"))?;
    if !removed {
        bail!("not logged in to {remote_name}; nothing to log out");
    }

    if json {
        let record = LogoutRecord {
            remote: &remote_name,
        };
        println!("{}", envelope_ok("auth", &record)?);
    } else {
        println!("Logged out of {}", style.bold(&remote_name));
    }
    Ok(())
}

/// Human-readable backend name for the status report.
const fn backend_label(backend: Backend) -> &'static str {
    match backend {
        Backend::Keyring => "keyring",
        Backend::File => "file",
    }
}

/// A gh-style status block: the remote heading, the sign-in line, and the
/// expiry.
fn render_status(
    remote: &str,
    display_name: &str,
    expires_at_ms: i64,
    backend: &str,
    style: Styler,
) -> String {
    format!(
        "{}\n  {} Logged in to {} account {} ({})\n  - Expires at: {}",
        style.bold(remote),
        style.green("✓"),
        remote,
        style.bold(display_name),
        backend,
        format_time_ms(expires_at_ms),
    )
}

/// The client label shown on the approval page and stored as the session's
/// user agent. The OS suffix lets the account page label the device like a
/// browser session.
fn client_label() -> String {
    let os = match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        other => other,
    };
    format!("sekai-cli/{} ({os})", env!("CARGO_PKG_VERSION"))
}

/// Start the device flow. The client label becomes the session's device
/// label on the account page.
async fn start_flow(client: &reqwest::Client, remote: &Url) -> anyhow::Result<DeviceStart> {
    let request = DeviceStartRequest {
        client: &client_label(),
    };
    let response = client
        .post(endpoint(remote, "api/auth/device/start")?)
        .json(&request)
        .send()
        .await
        .with_context(|| format!("auth login failed to reach {remote}"))?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("auth login got an unreadable response")?;
    if !status.is_success() {
        bail!(
            "auth login failed (HTTP {status}): {}",
            error_message(&body)
        );
    }
    serde_json::from_str(&body).context("auth login got an unreadable response")
}

/// Poll the token endpoint until the flow is approved or expires. The
/// server-advertised interval is clamped to at least one second.
async fn wait_for_approval(
    client: &reqwest::Client,
    remote: &Url,
    start: &DeviceStart,
) -> anyhow::Result<DeviceToken> {
    let token_endpoint = endpoint(remote, "api/auth/device/token")?;
    let deadline = Instant::now()
        + Duration::from_secs(u64::try_from(start.expires_in.max(0)).unwrap_or_default());
    let interval = Duration::from_secs(u64::try_from(start.interval.max(1)).unwrap_or(1));
    loop {
        tokio::time::sleep(interval).await;
        if Instant::now() >= deadline {
            bail!("the sign-in expired before it was approved; run `sekai auth login` again");
        }
        let response = client
            .post(token_endpoint.clone())
            .json(&DeviceTokenRequest {
                device_code: &start.device_code,
            })
            .send()
            .await
            .with_context(|| format!("auth login failed to reach {remote}"))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .context("auth login got an unreadable response")?;
        match classify(status, &body)? {
            Poll::Pending => {}
            Poll::Granted(token) => return Ok(token),
        }
    }
}

/// One poll answer: keep waiting, or the granted session.
#[derive(Debug)]
enum Poll {
    Pending,
    Granted(DeviceToken),
}

/// Turn one token-endpoint response into the next polling step. The error
/// codes follow RFC 8628: `authorization_pending` keeps the loop alive,
/// `expired_token` and `not_found` end it.
fn classify(status: reqwest::StatusCode, body: &str) -> anyhow::Result<Poll> {
    if status.is_success() {
        return Ok(Poll::Granted(
            serde_json::from_str(body).context("auth login got an unreadable response")?,
        ));
    }
    let message = error_message(body);
    match message.as_str() {
        "authorization_pending" => Ok(Poll::Pending),
        "expired_token" => {
            bail!("the sign-in expired before it was approved; run `sekai auth login` again")
        }
        "not_found" => {
            bail!(
                "the sign-in is no longer valid (expired or already used); run `sekai auth login` again"
            )
        }
        _ => bail!("auth login failed (HTTP {status}): {message}"),
    }
}

/// The auth API's error envelope is `{"error": code}`; anything else reads
/// as the raw body.
fn error_message(body: &str) -> String {
    serde_json::from_str::<AuthErrorBody>(body).map_or_else(|_| body.to_owned(), |err| err.error)
}

/// Best-effort browser launch; the URL is printed either way, so a failure
/// here never fails the login.
fn open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = {
        // rundll32 hands the URL to the shell without cmd.exe metacharacter
        // parsing, so `&` in a query string stays part of the URL.
        let mut command = std::process::Command::new("rundll32");
        command.arg("url.dll,FileProtocolHandler");
        command
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = std::process::Command::new("xdg-open");
    let _ = command
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// `POST /api/auth/device/start` request body.
#[derive(Serialize)]
struct DeviceStartRequest<'a> {
    client: &'a str,
}

/// The device-flow grant parameters the remote reports. `verification_uri`
/// is for humans who navigate manually; the CLI opens the complete one.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceStart {
    device_code: String,
    user_code: String,
    verification_uri_complete: String,
    expires_in: i64,
    interval: i64,
}

/// `POST /api/auth/device/token` request body.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceTokenRequest<'a> {
    device_code: &'a str,
}

/// The granted session: the raw token (the remote stores only its hash),
/// its ISO 8601 expiry, and the account it belongs to.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceToken {
    token: String,
    expires_at: String,
    user: DeviceUser,
}

/// The account fields the CLI reports and stores.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceUser {
    display_name: String,
}

/// The auth error envelope: `{"error": code}`.
#[derive(Deserialize)]
struct AuthErrorBody {
    error: String,
}

/// The `auth login` JSON payload (docs/json.md: `snake_case`, Unix millis).
#[derive(Serialize)]
struct LoginRecord<'a> {
    remote: &'a str,
    display_name: &'a str,
    expires_at_ms: i64,
}

/// The `auth status` JSON payload (docs/json.md: `snake_case`, Unix millis).
#[derive(Serialize)]
struct StatusRecord<'a> {
    remote: &'a str,
    display_name: &'a str,
    expires_at_ms: i64,
    backend: &'a str,
}

/// The `auth logout` JSON payload: the remote whose credential was removed.
#[derive(Serialize)]
struct LogoutRecord<'a> {
    remote: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    /// One captured HTTP request: the request line and the body.
    struct Captured {
        request_line: String,
        body: String,
    }

    /// A scripted mock remote: answers each connection with the next
    /// (status, body) pair, capturing the requests in order.
    fn mock_remote(
        responses: Vec<(u16, String)>,
    ) -> (String, std::thread::JoinHandle<Vec<Captured>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let mut captured = Vec::new();
            for (status, body) in responses {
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
                captured.push(Captured {
                    request_line: request_line.trim().to_owned(),
                    body: String::from_utf8(request_body).unwrap(),
                });
            }
            captured
        });
        (url, handle)
    }

    const START_BODY: &str = r#"{"deviceCode":"device-secret","userCode":"BCDF-GHJK","verificationUri":"http://127.0.0.1/device","verificationUriComplete":"http://127.0.0.1/device?user_code=BCDF-GHJK","expiresIn":600,"interval":0}"#;
    const GRANTED_BODY: &str = r#"{"token":"session-token","expiresAt":"2026-12-08T00:00:00Z","user":{"id":"01020304-0506-0708-090a-0b0c0d0e0f10","displayName":"topi","avatarUrl":null,"createdAt":"2026-01-01T00:00:00Z"}}"#;

    #[test]
    fn renders_the_start_request() {
        let request = DeviceStartRequest {
            client: "sekai-cli/0.1.0 (Linux)",
        };
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"client":"sekai-cli/0.1.0 (Linux)"}"#
        );
    }

    #[test]
    fn labels_the_client_with_the_os() {
        let label = client_label();
        assert!(
            label.starts_with(concat!("sekai-cli/", env!("CARGO_PKG_VERSION"), " (")),
            "{label}"
        );
        assert!(label.ends_with(')'), "{label}");
    }

    #[test]
    fn reads_the_granted_session() {
        let token: DeviceToken = serde_json::from_str(GRANTED_BODY).unwrap();
        assert_eq!(token.token, "session-token");
        assert_eq!(token.user.display_name, "topi");
        assert_eq!(
            token
                .expires_at
                .parse::<jiff::Timestamp>()
                .unwrap()
                .as_millisecond(),
            1_796_688_000_000
        );
    }

    #[test]
    fn classifies_poll_answers() {
        assert!(matches!(
            classify(
                reqwest::StatusCode::BAD_REQUEST,
                r#"{"error":"authorization_pending"}"#
            )
            .unwrap(),
            Poll::Pending
        ));
        assert!(matches!(
            classify(reqwest::StatusCode::OK, GRANTED_BODY).unwrap(),
            Poll::Granted(_)
        ));
        let expired = classify(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"error":"expired_token"}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(expired.contains("expired"), "{expired}");
        let gone = classify(reqwest::StatusCode::NOT_FOUND, r#"{"error":"not_found"}"#)
            .unwrap_err()
            .to_string();
        assert!(gone.contains("no longer valid"), "{gone}");
        let other = classify(reqwest::StatusCode::INTERNAL_SERVER_ERROR, "boom")
            .unwrap_err()
            .to_string();
        assert!(other.contains("HTTP 500"), "{other}");
        assert!(other.contains("boom"), "{other}");
    }

    fn live_credential() -> Credential {
        Credential {
            token: "session-token".to_owned(),
            expires_at_ms: 4_000_000_000_000,
            display_name: "topi".to_owned(),
        }
    }

    #[test]
    fn renders_the_status_record() {
        let record = StatusRecord {
            remote: "http://localhost:8787",
            display_name: "topi",
            expires_at_ms: 4_000_000_000_000,
            backend: "keyring",
        };
        assert_eq!(
            serde_json::to_string(&record).unwrap(),
            r#"{"remote":"http://localhost:8787","display_name":"topi","expires_at_ms":4000000000000,"backend":"keyring"}"#
        );
    }

    #[test]
    fn renders_the_status_lines() {
        assert_eq!(
            render_status(
                "http://localhost:8787",
                "topi",
                1_796_688_000_000,
                "file",
                Styler::disabled(),
            ),
            "http://localhost:8787\n  \
             ✓ Logged in to http://localhost:8787 account topi (file)\n  \
             - Expires at: 2026-12-08T00:00:00+00:00"
        );
    }

    #[tokio::test]
    async fn status_reports_a_stored_credential() {
        sekai_credential_local::testing::use_memory_store();
        let remote = Url::parse("http://127.0.0.1:9201").unwrap();
        sekai_credential_local::save(&remote, &live_credential()).unwrap();
        status(&remote, false, Styler::disabled()).await.unwrap();
        status(&remote, true, Styler::disabled()).await.unwrap();
    }

    #[tokio::test]
    async fn status_fails_without_a_credential() {
        sekai_credential_local::testing::use_memory_store();
        let remote = Url::parse("http://127.0.0.1:9202").unwrap();
        let err = status(&remote, false, Styler::disabled())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("not logged in"), "{err}");
        assert!(err.contains("sekai auth login"), "{err}");
    }

    #[tokio::test]
    async fn status_reports_an_expired_credential() {
        sekai_credential_local::testing::use_memory_store();
        let remote = Url::parse("http://127.0.0.1:9203").unwrap();
        let expired = Credential {
            expires_at_ms: 1_600_000_000_000,
            ..live_credential()
        };
        sekai_credential_local::save(&remote, &expired).unwrap();
        let err = status(&remote, false, Styler::disabled())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("expired"), "{err}");
        assert!(err.contains("auth login"), "{err}");
    }

    #[test]
    fn renders_the_logout_record() {
        let record = LogoutRecord {
            remote: "http://localhost:8787",
        };
        assert_eq!(
            serde_json::to_string(&record).unwrap(),
            r#"{"remote":"http://localhost:8787"}"#
        );
    }

    #[tokio::test]
    async fn logout_removes_the_stored_credential() {
        sekai_credential_local::testing::use_memory_store();
        let remote = Url::parse("http://127.0.0.1:9204").unwrap();
        sekai_credential_local::save(&remote, &live_credential()).unwrap();

        logout(&remote, false, Styler::disabled()).await.unwrap();
        assert_eq!(sekai_credential_local::load(&remote).unwrap(), None);
    }

    #[tokio::test]
    async fn logout_fails_without_a_credential() {
        sekai_credential_local::testing::use_memory_store();
        let remote = Url::parse("http://127.0.0.1:9205").unwrap();
        let err = logout(&remote, false, Styler::disabled())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("not logged in"), "{err}");
    }

    #[tokio::test]
    async fn login_stores_the_credential_in_the_keyring() {
        sekai_credential_local::testing::use_memory_store();
        let (url, server) = mock_remote(vec![
            (200, START_BODY.to_owned()),
            (400, r#"{"error":"authorization_pending"}"#.to_owned()),
            (200, GRANTED_BODY.to_owned()),
        ]);
        let remote = Url::parse(&url).unwrap();
        login(&remote, true, true, Styler::disabled())
            .await
            .unwrap();

        let stored = sekai_credential_local::load(&remote).unwrap().unwrap();
        assert_eq!(stored.token, "session-token");
        assert_eq!(stored.display_name, "topi");
        assert_eq!(stored.expires_at_ms, 1_796_688_000_000);

        let captured = server.join().unwrap();
        assert_eq!(
            captured[0].request_line,
            "POST /api/auth/device/start HTTP/1.1"
        );
        let client = client_label();
        assert_eq!(
            captured[0].body,
            serde_json::to_string(&DeviceStartRequest { client: &client }).unwrap()
        );
        assert_eq!(
            captured[1].request_line,
            "POST /api/auth/device/token HTTP/1.1"
        );
        assert_eq!(captured[1].body, r#"{"deviceCode":"device-secret"}"#);
        assert_eq!(captured[2].body, r#"{"deviceCode":"device-secret"}"#);
    }

    #[tokio::test]
    async fn login_fails_when_the_flow_expires_server_side() {
        let (url, server) = mock_remote(vec![
            (200, START_BODY.to_owned()),
            (400, r#"{"error":"expired_token"}"#.to_owned()),
        ]);
        let remote = Url::parse(&url).unwrap();
        let err = login(&remote, true, true, Styler::disabled())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("expired"), "{err}");
        assert_eq!(server.join().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn login_fails_when_the_local_deadline_passes() {
        // expiresIn 0: the deadline passes during the first interval wait,
        // before any token request.
        let expired_start = START_BODY.replace("\"expiresIn\":600", "\"expiresIn\":0");
        let (url, server) = mock_remote(vec![(200, expired_start)]);
        let remote = Url::parse(&url).unwrap();
        let err = login(&remote, true, true, Styler::disabled())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("expired"), "{err}");
        assert_eq!(server.join().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn login_fails_when_the_remote_refuses_the_start() {
        let (url, server) = mock_remote(vec![(503, r#"{"error":"busy"}"#.to_owned())]);
        let remote = Url::parse(&url).unwrap();
        let err = login(&remote, true, true, Styler::disabled())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("HTTP 503"), "{err}");
        assert!(err.contains("busy"), "{err}");
        server.join().unwrap();
    }
}
