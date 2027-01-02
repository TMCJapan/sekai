//! Git-style switch: rebuild the world from a branch, then point HEAD at
//! it.
//!
//! The world is rebuilt first and HEAD moves last, both under the world
//! lock. The other order would leave HEAD on the new branch over the old
//! world when the rebuild fails, and the next commit would then record the
//! old world on the new branch. A HEAD the store refuses to move after the
//! rebuild is reported as such ([`AppError::SwitchIncomplete`]).
//!
//! HEAD is read under that lock too: a commit or a switch of this world
//! moves HEAD only while holding it, so only a write that does not take
//! the lock, such as a ref operation or another worktree's switch, can
//! make the store refuse the move.
//!
//! The checks run before the world is touched: a branch that does not
//! exist, or that another worktree's HEAD names, is refused here first,
//! and the store repeats both checks, plus that HEAD is still the one read
//! here and the branch still names the commit rebuilt from, in the
//! transaction that moves HEAD.

use alloc::borrow::ToOwned;

use sekai_platform::{thread::ThreadRunner, time::Clock};
use sekai_storage::{MetaStore as _, Repository as _, SekaiStore};
use sekai_util::{CommitId, Ref, RefName, Scope};
use sekai_world::{WorldTree, lock::WorldLockMode};

use crate::error::{AppError, Lookup};
use crate::instance::{WorldGuard, WorldHandleMut};
use crate::progress::BuildProgress;
use crate::rebuild::{RebuildOptions, RebuildReport, RebuildTimings};

/// What [`WorldHandleMut::switch`] did.
#[derive(Debug, Clone)]
pub enum SwitchOutcome {
    /// HEAD already named the branch; nothing was touched.
    AlreadyOn {
        /// The branch's commit; `None` while it is unborn.
        commit: Option<CommitId>,
    },
    /// The world was rebuilt from the branch and HEAD now names it.
    Switched {
        /// The branch's commit, which the world now holds.
        commit: CommitId,
        /// What the rebuild wrote and deleted.
        report: RebuildReport,
        /// Per-phase timings of the rebuild.
        timings: RebuildTimings,
    },
}

impl<W: WorldTree, S: SekaiStore, T: ThreadRunner, B: Clock> WorldHandleMut<'_, W, S, T, B>
where
    W::Error: Send + Sync + 'static,
{
    /// Switch the opened worktree to the existing branch `branch`, as
    /// `git switch <branch>` does: rebuild the whole bound world from the
    /// branch's commit under the strict [`RebuildOptions`], then point
    /// HEAD at the branch.
    ///
    /// HEAD's own branch changes nothing ([`SwitchOutcome::AlreadyOn`]).
    /// A missing branch fails with [`AppError::NotFound`], and another
    /// worktree's HEAD branch with the store's `BranchCheckedOut`, both
    /// before the world is touched. An unborn HEAD switches too, and its
    /// branch, which has no ref, is gone afterwards, as in Git.
    ///
    /// The world lock is held from before HEAD is read until after it
    /// moves, so no commit or switch of this world moves HEAD in between;
    /// only a write that does not take the lock, such as a ref operation or
    /// another worktree's switch, can make the store refuse the move
    /// ([`AppError::SwitchIncomplete`]).
    ///
    /// Uncommitted world changes are not checked for: the rebuild
    /// overwrites them. See
    /// [`WorldHandleMut::checkout`](crate::instance::WorldHandleMut::checkout)
    /// for the rebuild's failure and cancellation guarantees. HEAD stays
    /// where it was when the rebuild fails or is cancelled. A switch
    /// cancelled once the rebuild has finished may or may not have moved
    /// HEAD: the world may then hold the branch while HEAD still names the
    /// old one, and switching again rebuilds the world and moves HEAD.
    pub async fn switch(
        &mut self,
        branch: RefName,
        progress_builder: &impl BuildProgress,
    ) -> Result<SwitchOutcome, AppError> {
        let guard = WorldGuard::acquire(self.world, WorldLockMode::Exclusive)?;
        let instance = &*self.instance;
        let head = instance.store.meta().head().await?;
        let target = Ref::branch(branch);
        if head.branch() == Some(&target.name) {
            let commit = instance
                .store
                .meta()
                .lookup_ref(&target)
                .await?
                .map(|record| record.commit);
            return Ok(SwitchOutcome::AlreadyOn { commit });
        }
        let commit = instance
            .existing_ref(&target, Lookup::SwitchTarget)
            .await?
            .commit;
        instance.refuse_checked_out(&target).await?;

        let (report, timings) = self
            .rebuild(
                &guard,
                commit,
                RebuildOptions::default(),
                Scope::World,
                progress_builder,
            )
            .await?;
        self.instance
            .store
            .meta_mut()
            .switch_head(&head, &target.name, commit)
            .await
            .map_err(|source| AppError::SwitchIncomplete {
                branch: target.name.as_str().to_owned(),
                source,
            })?;
        drop(guard);
        Ok(SwitchOutcome::Switched {
            commit,
            report,
            timings,
        })
    }
}
