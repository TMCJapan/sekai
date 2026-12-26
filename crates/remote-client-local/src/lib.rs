//! Local HTTP remote client for Sekai.
//!
//! `LocalRemoteClient` owns the transport details - base URL, repository
//! address, credentials, HTTP connection - and implements the backend-neutral
//! [`RemoteClient`] boundary from `sekai-remote-client`. A caller initializes
//! one client per remote operation and hands it to `sekai-app` through the
//! trait.

use std::fmt;
use std::net::IpAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Url;
use sekai_credential_local::Credential;
use sekai_remote_client::protocol::{MAX_LIST_HASHES, MAX_RESPONSE_LEN};
use sekai_remote_client::{
    RemoteClient, RemoteError, RemoteObject, RemotePushCommand, RemoteRef, RepoRecord, RepoSummary,
    RepositoryCommit, RepositoryRef,
};
use sekai_remote_client_wire::rest::{
    parse_advertisement_json, parse_error_body, parse_repo_record_json, parse_repo_summaries_json,
    parse_repository_commits_json, parse_repository_refs_json,
};
use sekai_remote_client_wire::{ObjectStreamDecoder, encode_push_body};
use sekai_util::{CommitId, Remote, RepoAddress, RepoName};
use serde::Serialize;

/// HTTP client for the remote API. reqwest's `rustls-no-provider`
/// feature leaves the crypto provider to the binary (ADR-0042): install
/// ring's once per process; a repeated install is a no-op.
///
/// ring's provider constructor is deprecated because ring lacks
/// post-quantum key exchange; ring stays because `aws-lc-rs` needs cmake
/// on every release target.
///
/// Connections time out after 10 seconds and each read after 30 seconds of
/// inactivity. There is no total-request deadline: a healthy bulk fetch may
/// legitimately transfer a large closure over a slow link.
///
/// Redirects are not followed: the API is a fixed endpoint set, and a
/// same-origin redirect could otherwise carry the bearer token to a
/// downgraded scheme.
#[expect(deprecated, reason = "ring is kept for cc-only builds; see ADR-0042")]
pub fn http_client() -> Result<reqwest::Client, RemoteError> {
    const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
    const READ_TIMEOUT: Duration = Duration::from_secs(30);
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|err| RemoteError::Local {
            message: format!("failed to build the HTTP client: {err}"),
        })
}

/// Canonical base URI stored for a remote.
///
/// The normalized origin plus the path without trailing slashes. Query and
/// fragment never identify a server base, and every spelling of one base
/// stores the same string.
pub fn canonical_base_uri(remote: &Url) -> String {
    let mut base = remote.origin().ascii_serialization();
    base.push_str(remote.path().trim_end_matches('/'));
    base
}

/// An endpoint under the remote's base URL. A trailing slash keeps `join`
/// from dropping the base's last path segment, so a reverse-proxied base
/// like `http://host/sekai` works too.
pub fn endpoint(base: &Url, path: &str) -> Result<Url, RemoteError> {
    let mut base = base.clone();
    if !base.path().ends_with('/') {
        base.set_path(&format!("{}/", base.path()));
    }
    base.join(path).map_err(|err| RemoteError::InvalidBaseUri {
        message: err.to_string(),
    })
}

fn format_time_ms(created_at_ms: i64) -> String {
    jiff::Timestamp::from_millisecond(created_at_ms).map_or_else(
        |_| format!("{created_at_ms}ms"),
        |time| time.display_with_offset(jiff::tz::Offset::UTC).to_string(),
    )
}

fn now_unix_ms() -> Result<i64, RemoteError> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| RemoteError::Local {
            message: String::from("the system clock is unreadable"),
        })?;
    i64::try_from(elapsed.as_millis()).map_err(|_| RemoteError::Local {
        message: String::from("the system clock is out of range"),
    })
}

/// Attach an unexpired bearer token when one is stored. Public endpoints
/// still proceed anonymously when the stored credential expired; returning
/// its expiry lets a 401 turn into the sign-in hint for private endpoints.
fn authorize_optional(
    request: reqwest::RequestBuilder,
    credential: Option<&Credential>,
) -> Result<(reqwest::RequestBuilder, Option<i64>), RemoteError> {
    let Some(credential) = credential else {
        return Ok((request, None));
    };
    let now_ms = now_unix_ms()?;
    if credential.expires_at_ms > now_ms {
        Ok((request.bearer_auth(&credential.token), None))
    } else {
        Ok((request, Some(credential.expires_at_ms)))
    }
}

fn expired_credential_error(base: &Url, expires_at_ms: i64) -> RemoteError {
    RemoteError::ExpiredCredential {
        remote: sekai_credential_local::remote_key(base),
        expires_at: format_time_ms(expires_at_ms),
    }
}

fn check_expired_optional(
    response: &reqwest::Response,
    expired_at_ms: Option<i64>,
    base: &Url,
) -> Result<(), RemoteError> {
    if response.status() == reqwest::StatusCode::UNAUTHORIZED
        && let Some(expires_at_ms) = expired_at_ms
    {
        return Err(expired_credential_error(base, expires_at_ms));
    }
    Ok(())
}

fn authorize_required(
    request: reqwest::RequestBuilder,
    credential: Option<&Credential>,
    base: &Url,
) -> Result<reqwest::RequestBuilder, RemoteError> {
    let remote = sekai_credential_local::remote_key(base);
    let Some(credential) = credential else {
        return Err(RemoteError::NotLoggedIn { remote });
    };
    let now_ms = now_unix_ms()?;
    if credential.expires_at_ms <= now_ms {
        return Err(expired_credential_error(base, credential.expires_at_ms));
    }
    Ok(request.bearer_auth(&credential.token))
}

/// Whether `url` targets the local machine, where plain `http` does not
/// leave the host.
fn is_loopback(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    host.parse::<IpAddr>().is_ok_and(|addr| addr.is_loopback())
}

/// HTTP-backed client for one sekai remote.
///
/// A repository-scoped client carries the base URI, repository address, and
/// optional credential together so callers such as `sekai-app` only see the
/// [`RemoteClient`] trait. Server-scoped commands (`repo create`, `repo
/// list`) construct the same client without a repository.
#[derive(Clone)]
pub struct LocalRemoteClient {
    base: Url,
    repo: Option<RepoAddress>,
    credential: Option<Credential>,
    http: reqwest::Client,
}

impl fmt::Debug for LocalRemoteClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalRemoteClient")
            .field("base", &self.base)
            .field("repo", &self.repo)
            .field("has_credential", &self.credential.is_some())
            .finish_non_exhaustive()
    }
}

impl LocalRemoteClient {
    /// Initialize a repository-scoped client from its parts.
    pub fn new(
        base_uri: impl AsRef<str>,
        repo: RepoAddress,
        credential: Option<Credential>,
    ) -> Result<Self, RemoteError> {
        Self::with_repo(Some(repo), base_uri.as_ref(), credential)
    }

    /// Initialize a repository-scoped client from a stored remote record.
    pub fn from_remote(
        remote: &Remote,
        credential: Option<Credential>,
    ) -> Result<Self, RemoteError> {
        Self::new(&remote.base_uri, remote.repo.clone(), credential)
    }

    /// Initialize a server-scoped client for repository management commands.
    pub fn server(
        base_uri: impl AsRef<str>,
        credential: Option<Credential>,
    ) -> Result<Self, RemoteError> {
        Self::with_repo(None, base_uri.as_ref(), credential)
    }

    fn with_repo(
        repo: Option<RepoAddress>,
        base_uri: &str,
        credential: Option<Credential>,
    ) -> Result<Self, RemoteError> {
        let parsed = Url::parse(base_uri).map_err(|err| RemoteError::InvalidBaseUri {
            message: format!("invalid remote URL {base_uri:?}: {err}"),
        })?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(RemoteError::InvalidBaseUri {
                message: format!("remote URL {base_uri:?} must be http or https"),
            });
        }
        if credential.is_some() && parsed.scheme() == "http" && !is_loopback(&parsed) {
            return Err(RemoteError::InvalidBaseUri {
                message: format!(
                    "refusing to send stored credentials over plain http to {base_uri:?}; use https"
                ),
            });
        }
        let canonical = canonical_base_uri(&parsed);
        let base = Url::parse(&canonical).map_err(|err| RemoteError::InvalidBaseUri {
            message: err.to_string(),
        })?;
        Ok(Self {
            base,
            repo,
            credential,
            http: http_client()?,
        })
    }

    /// Canonical base URI this client targets.
    pub fn base_uri(&self) -> String {
        canonical_base_uri(&self.base)
    }

    /// Repository this client is scoped to, when any.
    pub const fn repo(&self) -> Option<&RepoAddress> {
        self.repo.as_ref()
    }

    fn repository_path(&self) -> Result<String, RemoteError> {
        let repo = self.repo.as_ref().ok_or(RemoteError::MissingRepository)?;
        Ok(format!("v1/repos/{repo}"))
    }

    fn repository_display(&self) -> Result<(String, String), RemoteError> {
        let repository_path = self.repository_path()?;
        let display = format!(
            "{}/{}",
            self.base_uri().trim_end_matches('/'),
            repository_path
        );
        Ok((repository_path, display))
    }
}

impl RemoteClient for LocalRemoteClient {
    async fn list_refs(&self) -> Result<Vec<RemoteRef>, RemoteError> {
        let (repository_path, display_url) = self.repository_display()?;
        let info_url = endpoint(&self.base, &format!("{repository_path}/info/refs"))?;
        let operation = String::from("fetch");
        let request = self
            .http
            .get(info_url)
            .header(reqwest::header::ACCEPT, "application/json");
        let (request, expired_at_ms) = authorize_optional(request, self.credential.as_ref())?;
        let response = request
            .send()
            .await
            .map_err(|err| RemoteError::Unreachable {
                operation: operation.clone(),
                target: display_url.clone(),
                detail: err.to_string(),
            })?;
        check_expired_optional(&response, expired_at_ms, &self.base)?;
        let body = response_bytes(response, &operation).await?;
        parse_advertisement_json(&body)
            .map_err(|message| RemoteError::Protocol { operation, message })
    }

    async fn get_commits(
        &self,
        want: &[CommitId],
        have: &[CommitId],
    ) -> Result<Vec<RemoteObject>, RemoteError> {
        let (repository_path, display_url) = self.repository_display()?;
        let fetch_url = endpoint(&self.base, &format!("{repository_path}/fetch"))?;
        let operation = String::from("fetch");
        let have: Vec<String> = have
            .iter()
            .take(MAX_LIST_HASHES)
            .map(ToString::to_string)
            .collect();
        let mut objects = Vec::new();
        let mut received_bytes = 0usize;
        for batch in want.chunks(MAX_LIST_HASHES) {
            let body = FetchRequest {
                want: batch.iter().map(ToString::to_string).collect(),
                have: have.clone(),
            };
            let request = self
                .http
                .post(fetch_url.clone())
                .header(reqwest::header::ACCEPT, "application/octet-stream")
                .json(&body);
            let (request, expired_at_ms) = authorize_optional(request, self.credential.as_ref())?;
            let response = request
                .send()
                .await
                .map_err(|err| RemoteError::Unreachable {
                    operation: operation.clone(),
                    target: display_url.clone(),
                    detail: err.to_string(),
                })?;
            check_expired_optional(&response, expired_at_ms, &self.base)?;
            let remaining = MAX_RESPONSE_LEN
                .checked_sub(received_bytes)
                .ok_or_else(|| response_too_large(&operation))?;
            let (batch_objects, batch_bytes) =
                decode_fetch_response(response, &operation, remaining).await?;
            received_bytes = received_bytes
                .checked_add(batch_bytes)
                .ok_or_else(|| response_too_large(&operation))?;
            objects.extend(batch_objects);
        }
        Ok(objects)
    }

    async fn push(
        &self,
        commands: &[RemotePushCommand],
        objects: Vec<RemoteObject>,
    ) -> Result<(), RemoteError> {
        let (repository_path, display_url) = self.repository_display()?;
        let push_url = endpoint(&self.base, &format!("{repository_path}/push"))?;
        let operation = String::from("push");
        let request_body = PushCommandsRequest {
            commands: commands
                .iter()
                .map(|command| PushCommandRequest {
                    name: command.name.full_name(),
                    old: command.old.map(|commit| commit.to_string()),
                    new: command.new.map(|commit| commit.to_string()),
                    force: command.force,
                })
                .collect(),
        };
        let commands_json =
            serde_json::to_string(&request_body).map_err(|err| RemoteError::Local {
                message: format!("failed to encode push commands: {err}"),
            })?;
        let body =
            encode_push_body(&commands_json, objects).map_err(|message| RemoteError::Protocol {
                operation: operation.clone(),
                message,
            })?;
        let request = self
            .http
            .post(push_url)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .header(reqwest::header::ACCEPT, "application/json")
            .body(body);
        let request = authorize_required(request, self.credential.as_ref(), &self.base)?;
        let response = request
            .send()
            .await
            .map_err(|err| RemoteError::Unreachable {
                operation: operation.clone(),
                target: display_url.clone(),
                detail: err.to_string(),
            })?;
        // The server applies all commands atomically and reports failures
        // through the HTTP error body; a success body is informational.
        let _report = response_bytes(response, &operation).await?;
        Ok(())
    }

    async fn create_repo(
        &self,
        address: &RepoAddress,
        description: Option<&str>,
    ) -> Result<RepoRecord, RemoteError> {
        let operation = String::from("create repo");
        let url = endpoint(&self.base, "v1/repos")?;
        let body = CreateRepoRequest {
            organization: address.organization().as_str(),
            name: address.name().as_str(),
            description,
        };
        let request = self.http.post(url).json(&body);
        let request = authorize_required(request, self.credential.as_ref(), &self.base)?;
        let response = request
            .send()
            .await
            .map_err(|err| RemoteError::Unreachable {
                operation: operation.clone(),
                target: self.base_uri(),
                detail: err.to_string(),
            })?;
        let body = response_bytes(response, &operation).await?;
        parse_repo_record_json(&body)
            .map_err(|message| RemoteError::Protocol { operation, message })
    }

    async fn list_repos(
        &self,
        organization: Option<&RepoName>,
        limit: usize,
    ) -> Result<Vec<RepoSummary>, RemoteError> {
        let base_display = self.base_uri();
        let operation = String::from("list repos");
        let mut url = endpoint(&self.base, "v1/repos")?;
        if let Some(organization) = organization {
            url.query_pairs_mut()
                .append_pair("organization", organization.as_str());
        }
        let request = self.http.get(url);
        let (request, expired_at_ms) = authorize_optional(request, self.credential.as_ref())?;
        let response = request
            .send()
            .await
            .map_err(|err| RemoteError::Unreachable {
                operation: operation.clone(),
                target: base_display.clone(),
                detail: err.to_string(),
            })?;
        check_expired_optional(&response, expired_at_ms, &self.base)?;
        let body = response_bytes(response, &operation).await?;
        let mut summaries = parse_repo_summaries_json(&body)
            .map_err(|message| RemoteError::Protocol { operation, message })?;
        if limit > 0 {
            summaries.truncate(limit);
        }
        Ok(summaries)
    }

    async fn list_repository_refs(&self) -> Result<Vec<RepositoryRef>, RemoteError> {
        let (repository_path, display_url) = self.repository_display()?;
        let url = endpoint(&self.base, &format!("{repository_path}/refs"))?;
        let operation = String::from("list repository refs");
        let request = self
            .http
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json");
        let (request, expired_at_ms) = authorize_optional(request, self.credential.as_ref())?;
        let response = request
            .send()
            .await
            .map_err(|err| RemoteError::Unreachable {
                operation: operation.clone(),
                target: display_url,
                detail: err.to_string(),
            })?;
        check_expired_optional(&response, expired_at_ms, &self.base)?;
        let body = response_bytes(response, &operation).await?;
        parse_repository_refs_json(&body)
            .map_err(|message| RemoteError::Protocol { operation, message })
    }

    async fn list_repository_commits(
        &self,
        revision: &str,
        limit: usize,
    ) -> Result<Vec<RepositoryCommit>, RemoteError> {
        let (repository_path, display_url) = self.repository_display()?;
        let mut url = endpoint(&self.base, &format!("{repository_path}/commits"))?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("ref", revision);
            if limit > 0 {
                query.append_pair("limit", &limit.to_string());
            }
        }
        let operation = String::from("list repository commits");
        let request = self
            .http
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json");
        let (request, expired_at_ms) = authorize_optional(request, self.credential.as_ref())?;
        let response = request
            .send()
            .await
            .map_err(|err| RemoteError::Unreachable {
                operation: operation.clone(),
                target: display_url,
                detail: err.to_string(),
            })?;
        check_expired_optional(&response, expired_at_ms, &self.base)?;
        let body = response_bytes(response, &operation).await?;
        parse_repository_commits_json(&body)
            .map_err(|message| RemoteError::Protocol { operation, message })
    }
}

fn response_too_large(operation: &str) -> RemoteError {
    RemoteError::Protocol {
        operation: operation.to_owned(),
        message: format!("response body exceeds the {MAX_RESPONSE_LEN} byte cap"),
    }
}

fn max_response_len_u64() -> u64 {
    u64::try_from(MAX_RESPONSE_LEN).unwrap_or(u64::MAX)
}

/// Read a bounded response body as chunks without a full-body copy.
async fn read_response_body(
    mut response: reqwest::Response,
    operation: &str,
) -> Result<Vec<u8>, RemoteError> {
    if response
        .content_length()
        .is_some_and(|len| len > max_response_len_u64())
    {
        return Err(response_too_large(operation));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| RemoteError::Protocol {
            operation: operation.to_owned(),
            message: format!("got an unreadable response: {err}"),
        })?
    {
        let next_len = body.len().checked_add(chunk.len());
        if next_len.is_none_or(|len| len > MAX_RESPONSE_LEN) {
            return Err(response_too_large(operation));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Largest error response body kept to build a user-facing error message.
const MAX_ERROR_BODY_LEN: usize = 4 * 1024;

/// Read a bounded prefix of a non-success response body.
async fn read_error_body(
    mut response: reqwest::Response,
    operation: &str,
) -> Result<String, RemoteError> {
    let mut body = Vec::new();
    let mut truncated = false;
    while body.len() < MAX_ERROR_BODY_LEN {
        let Some(chunk) = response
            .chunk()
            .await
            .map_err(|err| RemoteError::Protocol {
                operation: operation.to_owned(),
                message: format!("got an unreadable response: {err}"),
            })?
        else {
            break;
        };
        let remaining = MAX_ERROR_BODY_LEN - body.len();
        if chunk.len() >= remaining {
            body.extend_from_slice(&chunk[..remaining]);
            truncated = true;
            break;
        }
        body.extend_from_slice(&chunk);
    }
    let mut text = String::from_utf8_lossy(&body).into_owned();
    if truncated {
        text.push_str("… (truncated)");
    }
    Ok(text)
}

async fn response_bytes(
    response: reqwest::Response,
    operation: &str,
) -> Result<Vec<u8>, RemoteError> {
    let status = response.status();
    if !status.is_success() {
        let text = read_error_body(response, operation).await?;
        return Err(http_error(operation, status.as_u16(), &text));
    }
    read_response_body(response, operation).await
}

/// Read a bounded fetch response and verify its postcard object stream.
///
/// `max_bytes` is the remaining whole-fetch byte budget, so batches across
/// one `get_commits` call share the same `MAX_RESPONSE_LEN` cap.
async fn decode_fetch_response(
    mut response: reqwest::Response,
    operation: &str,
    max_bytes: usize,
) -> Result<(Vec<RemoteObject>, usize), RemoteError> {
    let status = response.status();
    if !status.is_success() {
        let text = read_error_body(response, operation).await?;
        return Err(http_error(operation, status.as_u16(), &text));
    }
    let max_bytes_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    if response
        .content_length()
        .is_some_and(|len| len > max_bytes_u64)
    {
        return Err(response_too_large(operation));
    }
    let mut decoder = ObjectStreamDecoder::new();
    let mut received = 0usize;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| RemoteError::Protocol {
            operation: operation.to_owned(),
            message: format!("got an unreadable response: {err}"),
        })?
    {
        received = received
            .checked_add(chunk.len())
            .filter(|total| *total <= max_bytes)
            .ok_or_else(|| response_too_large(operation))?;
        decoder
            .push(&chunk)
            .map_err(|message| RemoteError::Protocol {
                operation: operation.to_owned(),
                message,
            })?;
    }
    let objects = decoder.finish().map_err(|message| RemoteError::Protocol {
        operation: operation.to_owned(),
        message,
    })?;
    Ok((objects, received))
}

fn http_error(operation: &str, status: u16, body: &str) -> RemoteError {
    match parse_error_body(body) {
        Some((code, message)) => RemoteError::Http {
            operation: operation.to_owned(),
            status,
            code: Some(code),
            message,
        },
        None => RemoteError::Http {
            operation: operation.to_owned(),
            status,
            code: None,
            message: body.to_owned(),
        },
    }
}

/// `POST /v1/repos` request body (ADR-0042). An absent description is
/// omitted, not sent as null.
#[derive(Serialize)]
struct CreateRepoRequest<'a> {
    organization: &'a str,
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
}

/// `POST {base}/fetch` body.
#[derive(Serialize)]
struct FetchRequest {
    want: Vec<String>,
    have: Vec<String>,
}

/// `POST {base}/push` commands record payload.
#[derive(Serialize)]
struct PushCommandsRequest {
    commands: Vec<PushCommandRequest>,
}

/// One compare-and-swap ref command in the commands record.
#[derive(Serialize)]
struct PushCommandRequest {
    #[serde(rename = "ref")]
    name: String,
    old: Option<String>,
    new: Option<String>,
    force: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote() -> Url {
        Url::parse("http://127.0.0.1:9300").unwrap()
    }

    fn credential() -> Credential {
        Credential {
            token: "session-token".to_owned(),
            expires_at_ms: 4_000_000_000_000,
            display_name: "topi".to_owned(),
        }
    }

    fn request() -> reqwest::RequestBuilder {
        http_client()
            .unwrap()
            .post("http://127.0.0.1:9300/v1/repos")
    }

    #[test]
    fn debug_output_redacts_the_stored_credential() {
        let client =
            LocalRemoteClient::server("http://127.0.0.1:9300", Some(credential())).unwrap();
        let debug = format!("{client:?}");
        assert!(!debug.contains("session-token"), "{debug}");
        assert!(debug.contains("has_credential: true"), "{debug}");

        let client = LocalRemoteClient::server("http://127.0.0.1:9300", None).unwrap();
        let debug = format!("{client:?}");
        assert!(debug.contains("has_credential: false"), "{debug}");
    }

    #[test]
    fn rejects_plain_http_credentials_to_non_loopback_hosts() {
        for base in ["http://example.com", "http://192.0.2.1:8080"] {
            let err = LocalRemoteClient::server(base, Some(credential())).unwrap_err();
            let message = err.to_string();
            assert!(message.contains("plain http"), "{message}");
        }
        for base in [
            "http://127.0.0.1:9300",
            "http://[::1]:9300",
            "http://localhost:9300",
            "https://example.com",
        ] {
            assert!(
                LocalRemoteClient::server(base, Some(credential())).is_ok(),
                "{base}"
            );
        }
        assert!(LocalRemoteClient::server("http://example.com", None).is_ok());
    }

    struct MockRequest {
        request_line: String,
        authorization: Option<String>,
    }

    fn mock_response(
        status: u16,
        body: impl Into<Vec<u8>>,
    ) -> (String, std::thread::JoinHandle<MockRequest>) {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let body = body.into();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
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
                let (name, value) = line.split_once(':').unwrap();
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.trim().parse().unwrap();
                } else if name.eq_ignore_ascii_case("authorization") {
                    authorization = Some(value.trim().to_owned());
                }
            }
            let mut request_body = vec![0u8; content_length];
            reader.read_exact(&mut request_body).unwrap();
            let mut stream = stream;
            write!(
                stream,
                "HTTP/1.1 {status} Test\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
            stream.flush().unwrap();
            MockRequest {
                request_line,
                authorization,
            }
        });
        (url, handle)
    }

    #[tokio::test]
    async fn list_repos_sends_the_stored_credential() {
        let (url, server) = mock_response(200, "[]");
        let client = LocalRemoteClient::server(url, Some(credential())).unwrap();
        assert_eq!(client.list_repos(None, 0).await.unwrap().len(), 0);
        assert_eq!(
            server.join().unwrap().authorization.as_deref(),
            Some("Bearer session-token")
        );
    }

    #[tokio::test]
    async fn reads_repository_refs_and_commits() {
        let refs_body = r#"[{"name":"refs/heads/main","commit":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","createdAtMs":7}]"#;
        let (url, server) = mock_response(200, refs_body);
        let client =
            LocalRemoteClient::new(url, RepoAddress::parse("foo/bar").unwrap(), None).unwrap();
        let refs = client.list_repository_refs().await.unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].name.full_name(), "refs/heads/main");
        assert_eq!(refs[0].created_at_ms, 7);
        assert!(
            server
                .join()
                .unwrap()
                .request_line
                .starts_with("GET /v1/repos/foo/bar/refs ")
        );

        let commits_body = r#"[{"id":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","createdAtMs":8}]"#;
        let (url, server) = mock_response(200, commits_body);
        let client =
            LocalRemoteClient::new(url, RepoAddress::parse("foo/bar").unwrap(), None).unwrap();
        let commits = client.list_repository_commits("main", 5).await.unwrap();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].created_at_ms, 8);
        let line = server.join().unwrap().request_line;
        assert!(
            line.starts_with("GET /v1/repos/foo/bar/commits?ref=main&limit=5 "),
            "{line}"
        );
    }

    #[tokio::test]
    async fn maps_history_errors_to_the_http_error_surface() {
        let (url, server) = mock_response(
            404,
            r#"{"code":"unknown_ref","message":"revision does not name a ref"}"#,
        );
        let client =
            LocalRemoteClient::new(url, RepoAddress::parse("foo/bar").unwrap(), None).unwrap();
        let err = client
            .list_repository_commits("missing", 0)
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                RemoteError::Http {
                    status: 404,
                    code: Some(ref code),
                    ..
                } if code == "unknown_ref"
            ),
            "{err}"
        );
        let line = server.join().unwrap().request_line;
        assert!(
            line.starts_with("GET /v1/repos/foo/bar/commits?ref=missing "),
            "{line}"
        );
    }

    #[tokio::test]
    async fn decodes_valid_repository_summaries_and_applies_the_limit() {
        let body = r#"[{"organization":"o1","name":"r1","description":"d"},
                      {"organization":"o2","name":"r2"}]"#;
        let (url, server) = mock_response(200, body);
        let client = LocalRemoteClient::server(url, None).unwrap();
        let summaries = client.list_repos(None, 1).await.unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].organization.as_str(), "o1");
        assert_eq!(summaries[0].name.as_str(), "r1");
        assert_eq!(summaries[0].description.as_deref(), Some("d"));
        server.join().unwrap();
    }

    #[tokio::test]
    async fn rejects_an_invalid_repository_record() {
        let body = r#"{"organization":"bad org","name":"repo","description":null,"created":true}"#;
        let (url, server) = mock_response(200, body);
        let client = LocalRemoteClient::server(url, Some(credential())).unwrap();
        let address = RepoAddress::parse("my-org/my-project").unwrap();
        let err = client.create_repo(&address, None).await.unwrap_err();
        assert!(
            matches!(
                err,
                RemoteError::Protocol { ref message, .. }
                    if message.contains("invalid organization")
            ),
            "{err}"
        );
        server.join().unwrap();
    }

    #[tokio::test]
    async fn rejects_an_invalid_repository_summary() {
        let body = r#"[{"organization":"my-org","name":"../escape","description":null}]"#;
        let (url, server) = mock_response(200, body);
        let client = LocalRemoteClient::server(url, None).unwrap();
        let err = client.list_repos(None, 0).await.unwrap_err();
        assert!(
            matches!(
                err,
                RemoteError::Protocol { ref message, .. }
                    if message.contains("invalid repository name")
            ),
            "{err}"
        );
        server.join().unwrap();
    }

    #[tokio::test]
    async fn list_repos_reports_an_expired_credential() {
        let (url, server) = mock_response(401, r#"{"code":"unauthorized","message":"login"}"#);
        let expired = Credential {
            expires_at_ms: 0,
            ..credential()
        };
        let client = LocalRemoteClient::server(url, Some(expired)).unwrap();
        let err = client.list_repos(None, 0).await.unwrap_err();
        assert!(
            matches!(err, RemoteError::ExpiredCredential { .. }),
            "{err}"
        );
        server.join().unwrap();
    }

    #[tokio::test]
    async fn truncates_a_large_http_error_body() {
        let body = "x".repeat(MAX_ERROR_BODY_LEN * 4);
        let (url, server) = mock_response(503, body);
        let client = LocalRemoteClient::server(url, None).unwrap();
        let err = client.list_repos(None, 0).await.unwrap_err();
        let RemoteError::Http { message, .. } = err else {
            panic!("expected an HTTP error, got {err}");
        };
        assert!(message.len() < MAX_ERROR_BODY_LEN + 32, "{}", message.len());
        assert!(message.ends_with("… (truncated)"), "{message}");
        server.join().unwrap();
    }

    #[tokio::test]
    async fn marks_an_error_body_at_the_cap_as_truncated() {
        let body = "x".repeat(MAX_ERROR_BODY_LEN);
        let (url, server) = mock_response(503, body);
        let client = LocalRemoteClient::server(url, None).unwrap();
        let err = client.list_repos(None, 0).await.unwrap_err();
        let RemoteError::Http { message, .. } = err else {
            panic!("expected an HTTP error, got {err}");
        };
        assert!(message.ends_with("… (truncated)"), "{message}");
        server.join().unwrap();
    }

    #[tokio::test]
    async fn does_not_follow_redirects_with_credentials() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" || header == "\n" {
                    break;
                }
            }
            let mut stream = stream;
            write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9/v1/repos\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            stream.flush().unwrap();
        });
        let client = LocalRemoteClient::server(url, Some(credential())).unwrap();
        let err = client.list_repos(None, 0).await.unwrap_err();
        assert!(
            matches!(err, RemoteError::Http { status: 302, .. }),
            "{err}"
        );
        handle.join().unwrap();
    }

    #[tokio::test]
    async fn attaches_the_stored_credential_as_a_bearer_token() {
        let credential = credential();
        let request = authorize_required(request(), Some(&credential), &remote())
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            request
                .headers()
                .get(reqwest::header::AUTHORIZATION)
                .unwrap(),
            "Bearer session-token"
        );
    }

    #[tokio::test]
    async fn refuses_a_missing_credential() {
        let err = authorize_required(request(), None, &remote())
            .unwrap_err()
            .to_string();
        assert!(err.contains("not logged in"), "{err}");
        assert!(err.contains("sekai auth login"), "{err}");
    }

    #[tokio::test]
    async fn refuses_an_expired_credential() {
        let expired = Credential {
            expires_at_ms: 0,
            ..credential()
        };
        let err = authorize_required(request(), Some(&expired), &remote())
            .unwrap_err()
            .to_string();
        assert!(err.contains("expired"), "{err}");
        assert!(err.contains("sekai auth login"), "{err}");
    }

    #[tokio::test]
    async fn optional_auth_skips_an_expired_credential_without_failing_public_reads() {
        let expired = Credential {
            expires_at_ms: 0,
            ..credential()
        };
        let (builder, skipped) = authorize_optional(request(), Some(&expired)).unwrap();
        let built = builder.build().unwrap();
        assert_eq!(skipped, Some(0));
        assert!(
            built
                .headers()
                .get(reqwest::header::AUTHORIZATION)
                .is_none()
        );

        let (builder, skipped) = authorize_optional(request(), Some(&credential())).unwrap();
        let built = builder.build().unwrap();
        assert_eq!(skipped, None);
        assert_eq!(
            built.headers().get(reqwest::header::AUTHORIZATION).unwrap(),
            "Bearer session-token"
        );
    }

    #[tokio::test]
    async fn get_commits_chunks_oversized_want_and_trims_have() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                assert!(request_line.starts_with("POST "), "{request_line}");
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
                bodies.push(body);
                let mut stream = stream;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                stream.flush().unwrap();
            }
            bodies
        });

        let hash = |index: u16, tag: u8| {
            let mut bytes = [0u8; 32];
            bytes[0] = tag;
            bytes[1..3].copy_from_slice(&index.to_be_bytes());
            CommitId(bytes)
        };
        let want: Vec<CommitId> = (0..=u16::try_from(MAX_LIST_HASHES).unwrap())
            .map(|index| hash(index, 0))
            .collect();
        let have: Vec<CommitId> = (0..u16::try_from(MAX_LIST_HASHES + 5).unwrap())
            .map(|index| hash(index, 1))
            .collect();
        let client =
            LocalRemoteClient::new(url, RepoAddress::parse("foo/bar").unwrap(), None).unwrap();
        let objects = client.get_commits(&want, &have).await.unwrap();
        assert_eq!(objects, Vec::<RemoteObject>::new());

        let bodies = server.join().unwrap();
        assert_eq!(bodies.len(), 2);
        let first: serde_json::Value = serde_json::from_slice(&bodies[0]).unwrap();
        assert_eq!(first["want"].as_array().unwrap().len(), MAX_LIST_HASHES);
        assert_eq!(first["have"].as_array().unwrap().len(), MAX_LIST_HASHES);
        let second: serde_json::Value = serde_json::from_slice(&bodies[1]).unwrap();
        assert_eq!(second["want"].as_array().unwrap().len(), 1);
        assert_eq!(second["want"][0], want[MAX_LIST_HASHES].to_string());
        assert_eq!(second["have"].as_array().unwrap().len(), MAX_LIST_HASHES);
    }

    #[test]
    fn renders_a_create_repo_request_body() {
        let request = CreateRepoRequest {
            organization: "my-org",
            name: "my-project",
            description: Some("My new repository"),
        };
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"organization":"my-org","name":"my-project","description":"My new repository"}"#
        );
        let request = CreateRepoRequest {
            organization: "my-org",
            name: "my-project",
            description: None,
        };
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"organization":"my-org","name":"my-project"}"#
        );
    }

    #[test]
    fn canonicalizes_the_stored_base_uri() {
        for (raw, expected) in [
            ("http://localhost:8787", "http://localhost:8787"),
            ("http://localhost:8787/", "http://localhost:8787"),
            ("HTTP://LocalHost:8787/", "http://localhost:8787"),
            ("https://example.com:443/", "https://example.com"),
            ("http://example.com:80", "http://example.com"),
            ("http://host/sekai", "http://host/sekai"),
            ("http://host/sekai///", "http://host/sekai"),
            ("https://host/sekai/?x=1#frag", "https://host/sekai"),
        ] {
            let url = Url::parse(raw).unwrap();
            assert_eq!(canonical_base_uri(&url), expected, "{raw}");
        }
    }

    #[test]
    fn joins_endpoints_onto_the_base() {
        for (base, path, expected) in [
            (
                "http://localhost:8787",
                "v1/repos",
                "http://localhost:8787/v1/repos",
            ),
            (
                "http://localhost:8787/",
                "v1/repos",
                "http://localhost:8787/v1/repos",
            ),
            (
                "http://host/sekai",
                "v1/repos",
                "http://host/sekai/v1/repos",
            ),
            (
                "https://host/sekai/",
                "v1/repos",
                "https://host/sekai/v1/repos",
            ),
            (
                "http://host/sekai",
                "api/auth/device/start",
                "http://host/sekai/api/auth/device/start",
            ),
        ] {
            let base = Url::parse(base).unwrap();
            assert_eq!(endpoint(&base, path).unwrap().as_str(), expected);
        }
    }
}
