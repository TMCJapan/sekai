//! Named remotes: the repositories a store syncs with.
//!
//! A remote is local configuration, not history: adding one records a
//! name, a repository address, and the server base URI. No ref moves, and
//! sync commands resolve the record when they run.

use alloc::string::String;
use alloc::vec::Vec;

use sekai_platform::{thread::ThreadRunner, time::Clock};
use sekai_storage::{MetaStore as _, SekaiStore, StorageError};
use sekai_util::{Remote, RemoteName, RepoAddress};

use crate::error::{AppError, NameKind};
use crate::instance::SekaiInstance;

impl<S: SekaiStore, T: ThreadRunner, B: Clock> SekaiInstance<S, T, B> {
    /// Register `name` for `repo` on `base_uri`, as `git remote add` does.
    ///
    /// An existing name fails with [`AppError::AlreadyExists`]. `base_uri`
    /// is the server base the caller validated; the store treats it as an
    /// opaque string. Returns the record as stored.
    pub async fn add_remote(
        &mut self,
        name: RemoteName,
        repo: RepoAddress,
        base_uri: String,
    ) -> Result<Remote, AppError> {
        let remote = Remote::new(name, repo, base_uri);
        self.store
            .meta_mut()
            .create_remote(&remote)
            .await
            .map_err(|error| match error {
                StorageError::RemoteExists { name } => AppError::AlreadyExists {
                    kind: NameKind::Remote,
                    name: String::from(name.as_str()),
                },
                other => AppError::Storage(other),
            })?;
        Ok(remote)
    }

    /// The remote registered under `name`, or `None` when absent.
    pub async fn lookup_remote(&self, name: &RemoteName) -> Result<Option<Remote>, AppError> {
        self.store
            .meta()
            .lookup_remote(name)
            .await
            .map_err(AppError::Storage)
    }

    /// Every remote in name order.
    pub async fn list_remotes(&self) -> Result<Vec<Remote>, AppError> {
        let mut remotes = Vec::new();
        self.store
            .meta()
            .visit_remotes(|remote| {
                remotes.push(remote.clone());
                true
            })
            .await?;
        Ok(remotes)
    }
}
