//! Checkout: rebuild the bound world from a commit, under the world lock.
//!
//! The rebuild itself is the shared engine in [`crate::rebuild`]; checkout
//! takes the world lock for the whole run and hands over.

use sekai_platform::{thread::ThreadRunner, time::Clock};
use sekai_storage::SekaiStore;
use sekai_util::{CommitId, Scope};
use sekai_world::{WorldTree, lock::WorldLockMode};

use crate::error::AppError;
use crate::instance::{WorldGuard, WorldHandleMut};
use crate::progress::BuildProgress;
use crate::rebuild::{CheckoutOptions, CheckoutReport, CheckoutTimings};

impl<W: WorldTree, S: SekaiStore, T: ThreadRunner, B: Clock> WorldHandleMut<'_, W, S, T, B>
where
    W::Error: Send + Sync + 'static,
{
    /// Rebuild the bound world from `commit`, returning execution report
    /// and per-phase timings.
    ///
    /// Only `scope` is rebuilt: region files outside the scope are never
    /// written, deleted, or otherwise touched. `progress_builder` counts the
    /// files to write or delete, stepping on the async side as each one
    /// finishes, never on the runner's threads.
    ///
    /// What each file needs is decided before any is touched, so refusing a
    /// missing file ([`MissingFilePolicy::Error`](crate::MissingFilePolicy::Error)) leaves the world as it
    /// was. A later failure or a cancelled checkout leaves it partly
    /// rebuilt, with every file either rebuilt or untouched, never partial;
    /// the world stays locked until every write already running has ended.
    ///
    /// Rebuilding writes (and may delete) region files, so it goes through
    /// `&mut self`: only one write session per world can exist at a time.
    pub async fn checkout(
        &mut self,
        commit: CommitId,
        options: CheckoutOptions,
        scope: Scope,
        progress_builder: &impl BuildProgress,
    ) -> Result<(CheckoutReport, CheckoutTimings), AppError> {
        let guard = WorldGuard::acquire(self.world, WorldLockMode::Exclusive)?;
        self.rebuild(&guard, commit, options, scope, progress_builder)
            .await
    }
}
