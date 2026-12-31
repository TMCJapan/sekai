//! Native fallback for the browser transport.
//!
//! The crate compiles off-wasm so workspace lints and tests can build it,
//! but Fetch API calls only exist in a browser.

use core::future::{Future, ready};

use sekai_remote_client::{
    RemoteError, RemoteObject, RemotePushCommand, RemoteRef, RepoRecord, RepoSummary,
    RepositoryCommit, RepositoryRef,
};
use sekai_util::{CommitId, RepoAddress, RepoName};

use super::BrowserRemoteClient;

fn unsupported<T>() -> Result<T, RemoteError> {
    Err(RemoteError::Local {
        message: String::from("the browser remote client requires the wasm32 target"),
    })
}

pub(crate) fn list_refs(
    _client: &BrowserRemoteClient,
) -> impl Future<Output = Result<Vec<RemoteRef>, RemoteError>> + Send {
    ready(unsupported())
}

pub(crate) fn get_commits(
    _client: &BrowserRemoteClient,
    _want: &[CommitId],
    _have: &[CommitId],
) -> impl Future<Output = Result<Vec<RemoteObject>, RemoteError>> + Send {
    ready(unsupported())
}

pub(crate) fn push(
    _client: &BrowserRemoteClient,
    _commands: &[RemotePushCommand],
    _objects: Vec<RemoteObject>,
) -> impl Future<Output = Result<(), RemoteError>> + Send {
    ready(unsupported())
}

pub(crate) fn create_repo(
    _client: &BrowserRemoteClient,
    _address: &RepoAddress,
    _description: Option<&str>,
) -> impl Future<Output = Result<RepoRecord, RemoteError>> + Send {
    ready(unsupported())
}

pub(crate) fn list_repos(
    _client: &BrowserRemoteClient,
    _organization: Option<&RepoName>,
    _limit: usize,
) -> impl Future<Output = Result<Vec<RepoSummary>, RemoteError>> + Send {
    ready(unsupported())
}

pub(crate) fn list_repository_refs(
    _client: &BrowserRemoteClient,
) -> impl Future<Output = Result<Vec<RepositoryRef>, RemoteError>> + Send {
    ready(unsupported())
}

pub(crate) fn list_repository_commits(
    _client: &BrowserRemoteClient,
    _revision: &str,
    _limit: usize,
) -> impl Future<Output = Result<Vec<RepositoryCommit>, RemoteError>> + Send {
    ready(unsupported())
}
