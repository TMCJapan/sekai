//! Browser remote client for Sekai.
//!
//! `BrowserRemoteClient` implements the backend-neutral [`RemoteClient`]
//! boundary over the browser Fetch API: it holds the base URL and optional
//! repository address, sends the browser's session cookies with credentialed
//! requests, and reuses the shared ADR-0041 wire codec and validation from
//! `sekai-remote-client-wire`.
//!
//! On `wasm32-unknown-unknown` the crate also exports a `wasm-bindgen` class
//! used by the site's JavaScript package. Native builds keep the same public
//! Rust surface for tests and workspace lints, with transport methods
//! reporting that they require wasm.

use core::fmt;
use core::future::Future;

use sekai_remote_client::{
    RemoteClient, RemoteError, RemoteObject, RemotePushCommand, RemoteRef, RepoRecord, RepoSummary,
    RepositoryCommit, RepositoryRef,
};
use sekai_util::{CommitId, Remote, RepoAddress, RepoName};
use url::Url;

#[cfg(target_arch = "wasm32")]
#[path = "transport_wasm.rs"]
mod transport;
#[cfg(not(target_arch = "wasm32"))]
#[path = "transport_native.rs"]
mod transport;

#[cfg(target_arch = "wasm32")]
mod wasm;

/// Browser HTTP client for one sekai remote.
///
/// Unlike `LocalRemoteClient`, the browser client stores no credentials: the
/// browser attaches the
/// same-origin session cookie when the worker requires a signed-in user, and
/// the worker enforces its CORS origin policy. Redirects are refused so a
/// credentialed request cannot be forwarded to another location.
#[derive(Clone)]
pub struct BrowserRemoteClient {
    base: Url,
    repo: Option<RepoAddress>,
}

impl fmt::Debug for BrowserRemoteClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserRemoteClient")
            .field("base", &self.base)
            .field("repo", &self.repo)
            .finish_non_exhaustive()
    }
}

impl BrowserRemoteClient {
    /// Initialize a repository-scoped client from its base URI and address.
    pub fn new(base_uri: impl AsRef<str>, repo: RepoAddress) -> Result<Self, RemoteError> {
        Self::with_repo(Some(repo), base_uri.as_ref())
    }

    /// Initialize a repository-scoped client from a stored remote record.
    pub fn from_remote(remote: &Remote) -> Result<Self, RemoteError> {
        Self::new(&remote.base_uri, remote.repo.clone())
    }

    /// Initialize a server-scoped client for repository management calls.
    pub fn server(base_uri: impl AsRef<str>) -> Result<Self, RemoteError> {
        Self::with_repo(None, base_uri.as_ref())
    }

    fn with_repo(repo: Option<RepoAddress>, base_uri: &str) -> Result<Self, RemoteError> {
        let parsed = Url::parse(base_uri).map_err(|err| RemoteError::InvalidBaseUri {
            message: format!("invalid remote URL {base_uri:?}: {err}"),
        })?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(RemoteError::InvalidBaseUri {
                message: format!("remote URL {base_uri:?} must be http or https"),
            });
        }
        let canonical = canonical_base_uri(&parsed);
        let base = Url::parse(&canonical).map_err(|err| RemoteError::InvalidBaseUri {
            message: err.to_string(),
        })?;
        Ok(Self { base, repo })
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

    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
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

impl RemoteClient for BrowserRemoteClient {
    fn list_refs(&self) -> impl Future<Output = Result<Vec<RemoteRef>, RemoteError>> + Send {
        transport::list_refs(self)
    }

    fn get_commits(
        &self,
        want: &[CommitId],
        have: &[CommitId],
    ) -> impl Future<Output = Result<Vec<RemoteObject>, RemoteError>> + Send {
        transport::get_commits(self, want, have)
    }

    fn push(
        &self,
        commands: &[RemotePushCommand],
        objects: Vec<RemoteObject>,
    ) -> impl Future<Output = Result<(), RemoteError>> + Send {
        transport::push(self, commands, objects)
    }

    fn create_repo(
        &self,
        address: &RepoAddress,
        description: Option<&str>,
    ) -> impl Future<Output = Result<RepoRecord, RemoteError>> + Send {
        transport::create_repo(self, address, description)
    }

    fn list_repos(
        &self,
        organization: Option<&RepoName>,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<RepoSummary>, RemoteError>> + Send {
        transport::list_repos(self, organization, limit)
    }

    fn list_repository_refs(
        &self,
    ) -> impl Future<Output = Result<Vec<RepositoryRef>, RemoteError>> + Send {
        transport::list_repository_refs(self)
    }

    fn list_repository_commits(
        &self,
        revision: &str,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<RepositoryCommit>, RemoteError>> + Send {
        transport::list_repository_commits(self, revision, limit)
    }
}

/// Canonical base URI stored for a remote.
///
/// The normalized origin plus the path without trailing slashes. Query and
/// fragment never identify a server base, and every spelling of one base
/// stores the same string.
fn canonical_base_uri(remote: &Url) -> String {
    let mut base = remote.origin().ascii_serialization();
    base.push_str(remote.path().trim_end_matches('/'));
    base
}

/// An endpoint under the remote's base URL. A trailing slash keeps `join`
/// from dropping the base's last path segment, so a reverse-proxied base
/// like `http://host/sekai` works too.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn endpoint(base: &Url, path: &str) -> Result<Url, RemoteError> {
    let mut base = base.clone();
    if !base.path().ends_with('/') {
        base.set_path(&format!("{}/", base.path()));
    }
    base.join(path).map_err(|err| RemoteError::InvalidBaseUri {
        message: err.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        ] {
            let base = Url::parse(base).unwrap();
            assert_eq!(endpoint(&base, path).unwrap().as_str(), expected);
        }
    }

    #[test]
    fn validates_base_uris_and_repository_addresses() {
        assert!(BrowserRemoteClient::server("http://localhost:8787").is_ok());
        assert!(BrowserRemoteClient::server("https://example.com/sekai").is_ok());
        assert!(BrowserRemoteClient::server("ftp://example.com").is_err());
        assert!(BrowserRemoteClient::server("not a url").is_err());

        let client = BrowserRemoteClient::new(
            "http://localhost:8787/sekai/",
            RepoAddress::parse("my-org/my-project").unwrap(),
        )
        .unwrap();
        assert_eq!(client.base_uri(), "http://localhost:8787/sekai");
        assert_eq!(
            client.repository_path().unwrap(),
            "v1/repos/my-org/my-project"
        );
        let debug = format!("{client:?}");
        assert!(
            debug.contains("my-org") && debug.contains("my-project"),
            "{debug}"
        );
    }
}
