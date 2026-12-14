//! Git-style restore: rebuild a selected portion of the live world from a
//! source commit, without recording history or moving refs.
//!
//! Rationale: `restore` is
//! [`checkout`](crate::WorldHandleMut::checkout) narrowed to
//! `git restore` semantics. Sekai has no index, so the default source
//! is HEAD's commit rather than git's index, and the
//! caller's [`Scope`] plays the pathspec. Region files are still rebuilt
//! wholesale from CAS blobs: a restored file's content is replaced, not
//! merged, so checkout's keep-chunk policies have no git analog here and
//! stay off. Only the overlay choice (git's `--overlay`/`--no-overlay`)
//! and the rebuild mechanics remain configurable.

use sekai_platform::{thread::ThreadRunner, time::Clock};
use sekai_storage::SekaiStore;
use sekai_util::{Revision, Scope};
use sekai_world::WorldTree;

use crate::error::AppError;
use crate::instance::WorldHandleMut;
use crate::progress::BuildProgress;
use crate::rebuild::{
    MissingBlobPolicy, MissingFilePolicy, RebuildOptions, RebuildReport, RebuildTimings,
};

/// Restore policy.
///
/// `Default` follows git restore's no-overlay mode: selected region files
/// the source does not know are deleted, chunks unknown to the source
/// vanish with the wholesale rebuild, missing blobs abort, and missing
/// files resolve sibling-first. The rebuild fan-out follows the
/// instance's runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RestoreOptions {
    /// Overlay mode: keep region files unknown to the source instead of
    /// deleting them (git restore `--overlay`).
    pub overlay: bool,
    /// How to handle a source blob missing from CAS.
    pub on_missing_blob: MissingBlobPolicy,
    /// Where to rebuild a source-known region whose file is missing.
    pub on_missing_file: MissingFilePolicy,
}

impl<W: WorldTree, S: SekaiStore, T: ThreadRunner, B: Clock> WorldHandleMut<'_, W, S, T, B>
where
    W::Error: Send + Sync + 'static,
{
    /// Restore the selected portion of the bound world from a source commit,
    /// returning the rebuild report and per-phase timings of the run.
    ///
    /// `source` defaults to HEAD's commit when `None` - git restore
    /// restores from the index, and sekai has no index, so HEAD is the
    /// default source. An unborn HEAD fails with
    /// [`AppError::NoCommits`]. Nothing is recorded and no ref moves.
    ///
    /// Only `scope` is rebuilt: region files outside it are never
    /// written, deleted, or otherwise touched. Inside it, files the
    /// source does not know are deleted unless [`RestoreOptions::overlay`]
    /// keeps them, and every rebuilt file holds exactly the source's
    /// chunks. The run plans before it touches any file and holds the
    /// world lock like checkout; see
    /// [`WorldHandleMut::checkout`](crate::instance::WorldHandleMut::checkout) for
    /// the failure and cancellation guarantees, which carry over whole.
    pub async fn restore(
        &mut self,
        source: Option<&Revision>,
        scope: Scope,
        options: RestoreOptions,
        progress_builder: &impl BuildProgress,
    ) -> Result<(RebuildReport, RebuildTimings), AppError> {
        let commit = match source {
            Some(revision) => self.instance.resolve_revision(revision).await?,
            None => self
                .instance
                .current_commit_id()
                .await?
                .ok_or(AppError::NoCommits)?,
        };
        let rebuild_options = RebuildOptions {
            keep_post_commit_files: options.overlay,
            keep_post_commit_chunks: false,
            keep_tombstoned_chunks: false,
            on_missing_blob: options.on_missing_blob,
            on_missing_file: options.on_missing_file,
        };
        self.checkout(commit, rebuild_options, scope, progress_builder)
            .await
    }
}
