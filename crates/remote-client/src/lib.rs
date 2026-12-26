//! Backend-neutral remote client boundaries.
//!
//! Owns the async [`RemoteClient`] trait, the validated values it exchanges
//! with concrete transports, and the shared remote error surface. Concrete
//! implementations live in sibling crates (`sekai-remote-client-local` for
//! the native CLI and `sekai-remote-client-browser` for wasm) and speak HTTP,
//! an in-memory fake, or another transport without touching `sekai-app`.
//!
//! The crate is `no_std` + `alloc` so `sekai-app` can orchestrate remote sync
//! while staying portable and runtime-free.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::future::Future;

use sekai_util::{
    ChunkHash, Commit, CommitId, DimHash, Ref, RegionHash, RepoAddress, RepoName, RootHash,
};

pub mod protocol;

pub use sekai_util::{Remote, RemoteName};

/// One ref advertised by a remote repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRef {
    /// Normalized full ref name.
    pub name: Ref,
    /// Commit the ref names.
    pub commit: CommitId,
    /// Whether the advertisement marks this ref active.
    pub active: bool,
}

/// One verified object delivered by a remote fetch stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteObject {
    /// A captured chunk payload keyed by its normalized chunk hash.
    Blob {
        /// Normalized chunk hash.
        hash: ChunkHash,
        /// Captured chunk payload.
        payload: Vec<u8>,
    },
    /// A root snapshot-tree node.
    Root {
        /// Canonical node hash.
        hash: RootHash,
        /// Canonical node bytes.
        payload: Vec<u8>,
    },
    /// A dimension snapshot-tree node.
    Dim {
        /// Canonical node hash.
        hash: DimHash,
        /// Canonical node bytes.
        payload: Vec<u8>,
    },
    /// A region snapshot-tree node.
    Region {
        /// Canonical node hash.
        hash: RegionHash,
        /// Canonical node bytes.
        payload: Vec<u8>,
    },
    /// A commit record verified against its content-addressed ID.
    Commit(Commit),
}

/// One compare-and-swap ref command in a push.
///
/// `old` must name the remote's current commit for the ref (`None` when the
/// ref is absent), and `new` is the commit to point it at (`None` deletes a
/// non-active ref). A non-forced update must fast-forward the ref.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePushCommand {
    /// Full refname of the remote ref to create, move, or delete.
    pub name: Ref,
    /// Commit the remote ref must currently name, or `None` when absent.
    pub old: Option<CommitId>,
    /// Commit the ref should name after the push, or `None` to delete it.
    pub new: Option<CommitId>,
    /// Whether a non-fast-forward move or overwrite is allowed.
    pub force: bool,
}

/// A hosted repository record returned by `POST /v1/repos`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRecord {
    /// Organization namespace.
    pub organization: RepoName,
    /// Repository name.
    pub name: RepoName,
    /// Optional human description.
    pub description: Option<String>,
    /// Whether this call created the repository.
    pub created: bool,
}

/// One hosted repository in a `GET /v1/repos` listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoSummary {
    /// Organization namespace.
    pub organization: RepoName,
    /// Repository name.
    pub name: RepoName,
    /// Optional human description.
    pub description: Option<String>,
}

/// One branch or tag in a repository history listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryRef {
    /// Normalized full ref name.
    pub name: Ref,
    /// Commit the ref names.
    pub commit: CommitId,
    /// Creation time as Unix millis.
    pub created_at_ms: u64,
}

/// One commit in a repository history listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryCommit {
    /// Content-addressed commit identifier.
    pub id: CommitId,
    /// Creation time as Unix millis.
    pub created_at_ms: u64,
}

/// Failure from a remote client operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteError {
    /// A repository-scoped operation was called on a server-only client.
    MissingRepository,
    /// The configured base URI is not a valid remote URL.
    InvalidBaseUri {
        /// What was wrong with the URI.
        message: String,
    },
    /// An authenticated operation found no stored credential.
    NotLoggedIn {
        /// Canonical remote base used in the sign-in hint.
        remote: String,
    },
    /// An authenticated operation found an expired credential.
    ExpiredCredential {
        /// Canonical remote base used in the sign-in hint.
        remote: String,
        /// Formatted expiry timestamp.
        expires_at: String,
    },
    /// The request never reached the remote.
    Unreachable {
        /// Operation being attempted.
        operation: String,
        /// Remote URL the request targeted.
        target: String,
        /// Transport failure detail.
        detail: String,
    },
    /// The remote answered with a non-success HTTP status.
    Http {
        /// Operation being attempted.
        operation: String,
        /// HTTP status code.
        status: u16,
        /// Remote error code, when the body carried one.
        code: Option<String>,
        /// Remote error message.
        message: String,
    },
    /// The response violated the remote protocol or could not be decoded.
    Protocol {
        /// Operation being attempted.
        operation: String,
        /// What was invalid.
        message: String,
    },
    /// A local client-side operation failed.
    Local {
        /// Failure detail.
        message: String,
    },
}

impl fmt::Display for RemoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingRepository => f.write_str("remote client has no repository configured"),
            Self::InvalidBaseUri { message } => write!(f, "invalid remote base URI: {message}"),
            Self::NotLoggedIn { remote } => write!(
                f,
                "not logged in to {remote}; run `sekai auth login --remote {remote}`"
            ),
            Self::ExpiredCredential { remote, expires_at } => write!(
                f,
                "the stored credential for {remote} expired at {expires_at}; \
                 run `sekai auth login --remote {remote}` again"
            ),
            Self::Unreachable {
                operation,
                target,
                detail,
            } => write!(f, "{operation} failed to reach {target}: {detail}"),
            Self::Http {
                operation,
                status,
                code,
                message,
            } => match code {
                Some(code) => {
                    write!(f, "{operation} failed (HTTP {status}): {message} ({code})")
                }
                None => write!(f, "{operation} failed (HTTP {status}): {message}"),
            },
            Self::Protocol { operation, message } => write!(f, "{operation} {message}"),
            Self::Local { message } => f.write_str(message),
        }
    }
}

impl core::error::Error for RemoteError {}

/// Async operations against a sekai remote repository.
///
/// The trait is the boundary between `sekai-app` orchestration and a concrete
/// transport. Implementations validate wire objects before returning them:
/// commits hash to their IDs, tree nodes match their canonical encodings, and
/// blobs decode and normalize to their chunk hashes.
pub trait RemoteClient: Send + Sync {
    /// Advertised refs in remote order.
    fn list_refs(&self) -> impl Future<Output = Result<Vec<RemoteRef>, RemoteError>> + Send;

    /// Fetch the object closure for `want` commits, excluding `have`.
    ///
    /// Despite the Git-style name, the response is the complete validated
    /// object stream needed to install the wanted commits: commits, snapshot
    /// tree nodes, and chunk blobs.
    ///
    /// The closure is returned in one `Vec`, so peak memory is proportional
    /// to the closure size; transports bound the encoded response size.
    fn get_commits(
        &self,
        want: &[CommitId],
        have: &[CommitId],
    ) -> impl Future<Output = Result<Vec<RemoteObject>, RemoteError>> + Send;

    /// Send compare-and-swap ref commands and the object closure they need.
    ///
    /// The remote verifies every object, stores the objects, and applies all
    /// ref moves atomically; any rejected command leaves every ref unchanged.
    fn push(
        &self,
        commands: &[RemotePushCommand],
        objects: Vec<RemoteObject>,
    ) -> impl Future<Output = Result<(), RemoteError>> + Send;

    /// Create a repository on the remote.
    fn create_repo(
        &self,
        address: &RepoAddress,
        description: Option<&str>,
    ) -> impl Future<Output = Result<RepoRecord, RemoteError>> + Send;

    /// List repositories on the remote, optionally filtered by organization.
    ///
    /// `limit` caps the returned list, keeping the remote's order; `0` means
    /// no limit. The cap is applied after fetching the collection because the
    /// hosted API has no pagination yet (ADR-0043).
    fn list_repos(
        &self,
        organization: Option<&RepoName>,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<RepoSummary>, RemoteError>> + Send;

    /// List the repository's branches and tags in refname order.
    fn list_repository_refs(
        &self,
    ) -> impl Future<Output = Result<Vec<RepositoryRef>, RemoteError>> + Send;

    /// List a revision's commit history, the target commit and its ancestors,
    /// newest first.
    ///
    /// `revision` follows the CLI revision grammar: a full commit ID, an
    /// abbreviated commit ID, or a ref name (short or qualified), optionally
    /// followed by one `~<n>` step. `limit` caps the returned commits; `0`
    /// uses the server's default.
    fn list_repository_commits(
        &self,
        revision: &str,
        limit: usize,
    ) -> impl Future<Output = Result<Vec<RepositoryCommit>, RemoteError>> + Send;
}
