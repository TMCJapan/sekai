//! Checkout subcommand execution, DTOs, and output rendering.

use anyhow::Context as _;
use sekai_app::Revision;
use sekai_storage_local::LocalStore;
use sekai_world_local::HostWorldTree;
use std::path::Path;

use super::progress::Bars;
use super::rebuild::{checkout_payload, print_checkout_timing_table};
use super::{ReportOut, resolve_selection};
use crate::cli::{OnMissingBlob, OnMissingFile, Selection};
use crate::envelope::envelope_ok;

pub struct CheckoutFlags {
    pub keep_post_commit_files: bool,
    pub keep_post_commit_chunks: bool,
    pub keep_tombstoned_chunks: bool,
    pub on_missing_blob: OnMissingBlob,
    pub on_missing_file: OnMissingFile,
    pub jobs: usize,
}

const fn map_options(flags: &CheckoutFlags) -> sekai_app::CheckoutOptions {
    sekai_app::CheckoutOptions {
        keep_post_commit_files: flags.keep_post_commit_files,
        keep_post_commit_chunks: flags.keep_post_commit_chunks,
        keep_tombstoned_chunks: flags.keep_tombstoned_chunks,
        on_missing_blob: match flags.on_missing_blob {
            OnMissingBlob::Abort => sekai_app::MissingBlobPolicy::Abort,
            OnMissingBlob::SkipChunk => sekai_app::MissingBlobPolicy::SkipChunk,
        },
        on_missing_file: match flags.on_missing_file {
            OnMissingFile::SiblingFirst => sekai_app::MissingFilePolicy::SiblingFirst,
            OnMissingFile::DerivedOnly => sekai_app::MissingFilePolicy::DerivedOnly,
            OnMissingFile::Error => sekai_app::MissingFilePolicy::Error,
        },
    }
}

pub async fn run(
    store: &str,
    world_path: impl AsRef<Path>,
    commit: &Revision,
    selection: &Selection,
    flags: &CheckoutFlags,
    out: ReportOut,
) -> anyhow::Result<()> {
    let mut world = HostWorldTree::new(&world_path)
        .with_context(|| format!("failed to inspect world {}", world_path.as_ref().display()))?;
    let mut instance = sekai_app::SekaiInstance::<LocalStore, _, _>::open_with(
        store,
        <crate::runner::OsThread as sekai_platform::thread::ThreadRunner>::new(flags.jobs),
        crate::time::OsTime,
    )
    .await
    .with_context(|| format!("checkout of {} failed", world_path.as_ref().display()))?;
    let id = instance
        .resolve_revision(commit)
        .await
        .with_context(|| format!("commit {commit} failed to resolve"))?;
    let scope = resolve_selection(&instance, selection).await?;
    let options = map_options(flags);
    if !out.json {
        eprintln!(
            "checkout {} to commit {} (scope: {}, policy: {})",
            world_path.as_ref().display(),
            id,
            selection.describe(),
            policy_summary(flags),
        );
    }
    let bars = Bars::new(out.progress);
    let (report, timings) = instance
        .world_mut(&mut world)
        .checkout(id, options, scope, &bars)
        .await
        .with_context(|| {
            format!(
                "checkout of {} to commit {commit} failed",
                world_path.as_ref().display()
            )
        })?;
    if out.json {
        println!(
            "{}",
            envelope_ok("checkout", &checkout_payload(&report, &timings, out.timing))?
        );
        return Ok(());
    }
    let style = out.style;
    println!(
        "commit {} restored: {} files rewritten, {} files deleted, {} chunks restored",
        style.bold(&id.to_string()),
        report.files_written,
        report.files_deleted,
        report.chunks_restored
    );
    if out.timing {
        print_checkout_timing_table(&timings, style);
    }
    Ok(())
}

/// One-line human summary of the restore policy for the pre-run echo.
fn policy_summary(flags: &CheckoutFlags) -> String {
    let mut parts = Vec::new();
    if flags.keep_post_commit_files {
        parts.push("keep files");
    }
    if flags.keep_post_commit_chunks {
        parts.push("keep chunks");
    }
    if flags.keep_tombstoned_chunks {
        parts.push("keep tombstones");
    }
    if matches!(flags.on_missing_blob, OnMissingBlob::SkipChunk) {
        parts.push("skip missing blobs");
    }
    if !matches!(flags.on_missing_file, OnMissingFile::SiblingFirst) {
        parts.push(match flags.on_missing_file {
            OnMissingFile::SiblingFirst => "sibling-first",
            OnMissingFile::DerivedOnly => "derived-only",
            OnMissingFile::Error => "missing-file error",
        });
    }
    if parts.is_empty() {
        return "strict".to_owned();
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_strategy_flags_to_options() {
        let strict = CheckoutFlags {
            keep_post_commit_files: false,
            keep_post_commit_chunks: false,
            keep_tombstoned_chunks: false,
            on_missing_blob: OnMissingBlob::Abort,
            on_missing_file: OnMissingFile::SiblingFirst,
            jobs: 0,
        };
        assert_eq!(map_options(&strict), sekai_app::CheckoutOptions::default());

        let lenient = CheckoutFlags {
            keep_post_commit_files: true,
            keep_post_commit_chunks: true,
            keep_tombstoned_chunks: true,
            on_missing_blob: OnMissingBlob::SkipChunk,
            on_missing_file: OnMissingFile::Error,
            jobs: 3,
        };
        assert_eq!(
            map_options(&lenient),
            sekai_app::CheckoutOptions {
                keep_post_commit_files: true,
                keep_post_commit_chunks: true,
                keep_tombstoned_chunks: true,
                on_missing_blob: sekai_app::MissingBlobPolicy::SkipChunk,
                on_missing_file: sekai_app::MissingFilePolicy::Error,
            }
        );
    }

    #[test]
    fn summarizes_restore_policy() {
        let strict = CheckoutFlags {
            keep_post_commit_files: false,
            keep_post_commit_chunks: false,
            keep_tombstoned_chunks: false,
            on_missing_blob: OnMissingBlob::Abort,
            on_missing_file: OnMissingFile::SiblingFirst,
            jobs: 0,
        };
        assert_eq!(policy_summary(&strict), "strict");

        let lenient = CheckoutFlags {
            keep_post_commit_files: true,
            keep_post_commit_chunks: false,
            keep_tombstoned_chunks: true,
            on_missing_blob: OnMissingBlob::SkipChunk,
            on_missing_file: OnMissingFile::Error,
            jobs: 0,
        };
        assert_eq!(
            policy_summary(&lenient),
            "keep files, keep tombstones, skip missing blobs, missing-file error"
        );
    }
}
