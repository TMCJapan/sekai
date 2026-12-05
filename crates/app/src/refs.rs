//! Ref objects: the store's named, movable pointers to commits.
//!
//! A ref names a commit and moves with the history it names. New commits
//! land on the HEAD of the worktree the store was opened from and move
//! HEAD's branch through the store; the commands here create, move, and
//! delete the others.
//!
//! A branch any worktree's HEAD names is held: only a commit or a
//! checkout moves it. The opened worktree's HEAD is checked here before
//! anything is written; the store's checked-out query refuses the other
//! worktrees' before a lookup or start point, and every write repeats the
//! check inside its transaction.

use alloc::borrow::ToOwned;
use alloc::vec::Vec;

use sekai_platform::{thread::ThreadRunner, time::Clock};
use sekai_storage::{MetaStore as _, ResolveError, SekaiStore, StorageError};
use sekai_util::{
    CommitId, CommitRef, Ref, RefKind, RefName, Revision,
    worktree::{Head, HeadState},
};

use crate::error::{AppError, Lookup, NameKind, RefOperation, commit_error};
use crate::instance::SekaiInstance;

/// A branch [`SekaiInstance::rename_branch`] renamed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamedBranch {
    /// The name it had.
    pub old: RefName,
    /// The name it has now.
    pub new: RefName,
    /// Its commit; `None` for an unborn branch, whose HEADs alone were
    /// renamed.
    pub commit: Option<CommitId>,
}

/// A branch as [`SekaiInstance::list_branches`] lists it from the opened
/// worktree: `head` depends on where the store was opened, and the unborn
/// branch HEAD names is listed with no ref behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedBranch {
    /// The branch.
    pub name: RefName,
    /// Its commit; `None` for the unborn branch HEAD names.
    pub commit: Option<CommitId>,
    /// Whether the opened worktree's HEAD names it.
    pub head: bool,
}

impl<S: SekaiStore, T: ThreadRunner, B: Clock> SekaiInstance<S, T, B> {
    /// The opened worktree's HEAD, resolved against the refs.
    pub async fn head(&self) -> Result<HeadState, AppError> {
        Ok(sekai_storage::refs::head_state(self.store.meta()).await?)
    }

    /// `head`, any worktree's, resolved against the refs. Unlike
    /// [`Self::head`], it works from any location the store was opened at.
    pub async fn resolve_head(&self, head: Head) -> Result<HeadState, AppError> {
        Ok(sekai_storage::refs::resolve_head(self.store.meta(), head).await?)
    }

    /// Every branch in full refname order, HEAD's flagged.
    ///
    /// The unborn branch HEAD names is listed too, with no commit, so a
    /// fresh store lists `main` (deviation: Git lists only refs, and an
    /// unborn branch has none).
    pub async fn list_branches(&self) -> Result<Vec<ListedBranch>, AppError> {
        let head = self.head().await?;
        let refs = sekai_storage::refs::list_refs_of(self.store.meta(), RefKind::Branch)
            .await
            .map_err(AppError::Commit)?;
        let mut branches: Vec<ListedBranch> = refs
            .into_iter()
            .map(|record| ListedBranch {
                head: head.branch() == Some(&record.name.name),
                name: record.name.name,
                commit: Some(record.commit),
            })
            .collect();
        // Within one ref kind, short names sort as their full refnames do.
        if let HeadState::Unborn { branch } = head
            && let Err(at) = branches.binary_search_by(|listed| listed.name.cmp(&branch))
        {
            branches.insert(
                at,
                ListedBranch {
                    name: branch,
                    commit: None,
                    head: true,
                },
            );
        }
        Ok(branches)
    }

    /// Refuse a branch another worktree's HEAD names, reporting the store's
    /// [`StorageError::BranchCheckedOut`]. The caller checks the opened
    /// worktree first ([`AppError::CheckedOut`]); this runs before a start
    /// point is resolved or a ref looked up, so the refusal keeps its
    /// precedence. Every write repeats the check in its transaction.
    async fn refuse_checked_out(&self, name: &Ref) -> Result<(), AppError> {
        if self.store.meta().checked_out(name).await? {
            return Err(AppError::Storage(StorageError::BranchCheckedOut {
                name: name.name.as_str().to_owned(),
            }));
        }
        Ok(())
    }

    /// Create the branch `name` at `start`, HEAD's commit by default, as
    /// `git branch [-f] <name> [<start>]` does. Returns the ref with the
    /// commit it names now.
    ///
    /// An existing branch fails with [`AppError::AlreadyExists`] unless
    /// `force` moves it. A branch any worktree's HEAD names is refused,
    /// forced or not, even onto the commit it already names, and so is the
    /// unborn one a HEAD names (deviation: Git creates it, moving that HEAD
    /// onto `start`): the opened worktree's with [`AppError::CheckedOut`],
    /// another's with the store's `BranchCheckedOut`. Without `start`, an
    /// unborn HEAD has no commit to start from.
    pub async fn create_branch(
        &mut self,
        name: RefName,
        start: Option<&Revision>,
        force: bool,
    ) -> Result<CommitRef, AppError> {
        let name = Ref::branch(name);
        let exists = self.store.meta().lookup_ref(&name).await?.is_some();
        // Git checks the name before it resolves the start point.
        if exists && !force {
            return Err(AppError::AlreadyExists {
                kind: NameKind::Branch,
                name: name.name.as_str().to_owned(),
            });
        }
        let head = self.head().await?;
        if head.names(&name) {
            let op = if exists {
                RefOperation::ForceUpdate
            } else {
                RefOperation::Create
            };
            return Err(AppError::CheckedOut {
                op,
                name: name.name.as_str().to_owned(),
            });
        }
        self.refuse_checked_out(&name).await?;
        // The default start is the HEAD already read for the check above.
        let commit = match start {
            Some(revision) => self.resolve_revision(revision).await?,
            None => match head {
                HeadState::Attached { commit, .. } | HeadState::Detached { commit } => commit,
                HeadState::Unborn { branch } => {
                    return Err(AppError::Revision(ResolveError::UnbornHead { branch }));
                }
            },
        };
        let meta = self.store.meta_mut();
        if exists {
            meta.move_ref(&name, commit).await?;
        } else {
            meta.create_ref(&name, commit).await?;
        }
        Ok(CommitRef::new(name, commit))
    }

    /// Delete the branch `name`, as `git branch -d` does, or `-D` with
    /// `force`, and return it with the commit it named.
    ///
    /// The opened worktree's HEAD branch fails with
    /// [`AppError::CheckedOut`], checked before the name is looked up, and
    /// another worktree's with the store's `BranchCheckedOut`; a missing
    /// branch with [`AppError::NotFound`]. Without `force`, a branch whose
    /// commit HEAD's history does not hold fails with
    /// [`AppError::NotMerged`], as does every branch while HEAD is unborn.
    pub async fn delete_branch(
        &mut self,
        name: RefName,
        force: bool,
    ) -> Result<CommitRef, AppError> {
        let name = Ref::branch(name);
        let head = self.head().await?;
        if head.names(&name) {
            return Err(AppError::CheckedOut {
                op: RefOperation::Delete,
                name: name.name.as_str().to_owned(),
            });
        }
        self.refuse_checked_out(&name).await?;
        let not_found = || AppError::NotFound {
            kind: Lookup::Branch,
            name: name.name.as_str().to_owned(),
        };
        let record = self
            .store
            .meta()
            .lookup_ref(&name)
            .await?
            .ok_or_else(not_found)?;
        if !force {
            let merged = match head.commit() {
                Some(tip) => {
                    sekai_storage::graph::is_ancestor(self.store.meta(), record.commit, tip)
                        .await
                        .map_err(commit_error)?
                }
                None => false,
            };
            if !merged {
                return Err(AppError::NotMerged {
                    name: name.name.as_str().to_owned(),
                });
            }
        }
        if self.store.meta_mut().delete_ref(&name).await? {
            Ok(record)
        } else {
            Err(not_found())
        }
    }

    /// Rename the branch `old`, HEAD's by default, to `new`, as
    /// `git branch -m [<old>] <new>` does, or `-M` with `force`.
    ///
    /// Every worktree HEAD that names `old` follows it to `new` in the
    /// same step, and an unborn `old` renames only those HEADs. Renaming
    /// onto itself changes nothing. The checks run in Git's order. A
    /// missing `old` fails with [`AppError::NotFound`], and a detached
    /// HEAD has no branch to default to ([`AppError::NoCurrentBranch`]).
    /// An existing `new` then fails with [`AppError::AlreadyExists`]
    /// unless `force` overwrites it, and an unborn `old` never does
    /// (deviation: Git moves its HEADs onto `new`'s commit with no
    /// checkout). A `new` any worktree's HEAD names is refused last, born
    /// or unborn (deviation: Git renames onto the unborn branch a HEAD
    /// names, making it born): the opened worktree's with
    /// [`AppError::CheckedOut`], another's with the store's
    /// `BranchCheckedOut`.
    pub async fn rename_branch(
        &mut self,
        old: Option<RefName>,
        new: RefName,
        force: bool,
    ) -> Result<RenamedBranch, AppError> {
        let head = self.head().await?;
        let from = Ref::branch(match old {
            Some(old) => old,
            None => head.branch().cloned().ok_or(AppError::NoCurrentBranch)?,
        });
        let to = Ref::branch(new);
        // The store checks inside its transaction, in Git's order; only
        // the wording of its refusals is the app's.
        let commit = self
            .store
            .meta_mut()
            .rename_ref(&from, &to, force)
            .await
            .map_err(|error| match error {
                StorageError::UnknownRef { .. } => AppError::NotFound {
                    kind: Lookup::Branch,
                    name: from.name.as_str().to_owned(),
                },
                StorageError::RefExists { .. } => AppError::AlreadyExists {
                    kind: NameKind::Branch,
                    name: to.name.as_str().to_owned(),
                },
                StorageError::BranchCheckedOut { .. } if head.names(&to) => AppError::CheckedOut {
                    op: if head.commit().is_some() {
                        RefOperation::ForceUpdate
                    } else {
                        RefOperation::Create
                    },
                    name: to.name.as_str().to_owned(),
                },
                other => AppError::Storage(other),
            })?;
        Ok(RenamedBranch {
            old: from.name,
            new: to.name,
            commit,
        })
    }

    /// The commit the next one would continue: HEAD's commit.
    ///
    /// `None` when HEAD is unborn. The next commit then records with no
    /// parents, starting a fresh root even if the store already holds
    /// commits. Fails when the store was opened from no worktree.
    ///
    /// This is not [`SekaiInstance::latest_commit_id`], which reports the
    /// newest stored commit: HEAD's commit need not be the newest.
    ///
    /// Any caller may run it, including one holding a world lock.
    pub async fn current_commit_id(&self) -> Result<Option<CommitId>, AppError> {
        Ok(self.head().await?.commit())
    }
}
