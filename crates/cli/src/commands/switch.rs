//! Switch subcommand execution and output rendering.
//!
//! The report carries checkout's counts and timing phases: a switch is a
//! whole-world checkout of the branch followed by the HEAD move.

use anyhow::Context as _;
use sekai_app::{AppError, RebuildReport, RebuildTimings, Ref, RefName, SwitchOutcome};
use sekai_storage_local::LocalStore;
use sekai_world_local::HostWorldTree;
use serde::Serialize;
use std::path::Path;

use super::ReportOut;
use super::progress::Bars;
use super::rebuild::{RebuildPayload, print_rebuild_timing_table, rebuild_payload};
use crate::envelope::envelope_ok;

pub async fn run(
    store: &str,
    world_path: impl AsRef<Path>,
    branch: &RefName,
    jobs: usize,
    out: ReportOut,
) -> anyhow::Result<()> {
    let world_path = world_path.as_ref();
    let mut world = HostWorldTree::new(world_path)
        .with_context(|| format!("failed to inspect world {}", world_path.display()))?;
    let mut instance = sekai_app::SekaiInstance::<LocalStore, _, _>::open_with(
        store,
        <crate::runner::OsThread as sekai_platform::thread::ThreadRunner>::new(jobs),
        crate::time::OsTime,
    )
    .await
    .with_context(|| format!("switch of {} failed", world_path.display()))?;
    let bars = Bars::new(out.progress);
    let outcome = instance
        .world_mut(&mut world)
        .switch(branch.clone(), &bars)
        .await
        .with_context(|| {
            format!(
                "switch of {} to branch {branch} failed",
                world_path.display()
            )
        })?;
    if out.json {
        println!(
            "{}",
            envelope_ok("switch", &switch_payload(branch, &outcome, out.timing))?
        );
        return Ok(());
    }
    let style = out.style;
    match outcome {
        SwitchOutcome::AlreadyOn { .. } => {
            println!("Already on '{}'", style.bold(branch.as_str()));
        }
        SwitchOutcome::Switched {
            report, timings, ..
        } => {
            println!(
                "Switched to branch '{}': {} files rewritten, {} files deleted, {} chunks restored",
                style.bold(branch.as_str()),
                report.files_written,
                report.files_deleted,
                report.chunks_restored
            );
            if out.timing {
                print_rebuild_timing_table(&timings, style);
            }
        }
    }
    Ok(())
}

/// The branch HEAD names now, its commit (`null` while unborn), whether
/// HEAD moved, and checkout's counts and timings for the rebuild.
#[derive(Serialize)]
struct SwitchPayload {
    branch: String,
    commit: Option<String>,
    switched: bool,
    #[serde(flatten)]
    rebuild: RebuildPayload,
}

/// A switch to HEAD's own branch rebuilds nothing, so it reports zero
/// counts and no timing block.
fn switch_payload(branch: &RefName, outcome: &SwitchOutcome, timing: bool) -> SwitchPayload {
    let branch = Ref::branch(branch.clone()).full_name();
    match outcome {
        SwitchOutcome::AlreadyOn { commit } => SwitchPayload {
            branch,
            commit: commit.map(|commit| commit.to_string()),
            switched: false,
            rebuild: rebuild_payload(
                &RebuildReport {
                    files_written: 0,
                    files_deleted: 0,
                    chunks_restored: 0,
                },
                &RebuildTimings::default(),
                false,
            ),
        },
        SwitchOutcome::Switched {
            commit,
            report,
            timings,
        } => SwitchPayload {
            branch,
            commit: Some(commit.to_string()),
            switched: true,
            rebuild: rebuild_payload(report, timings, timing),
        },
    }
}

/// Advice after a rebuild whose HEAD move the store refused: the world
/// now holds the branch while HEAD does not, so committing would record
/// it on HEAD's branch.
pub(super) fn hint(err: &AppError) -> Option<String> {
    let AppError::SwitchIncomplete { branch, .. } = err else {
        return None;
    };
    Some(format!(
        "The world now holds branch '{branch}'; before committing, rebuild it from HEAD with 'sekai checkout <world> HEAD', or retry the switch"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::time::Duration;
    use sekai_app::CommitId;

    #[test]
    fn renders_switch_payload() {
        let dev = RefName::parse("dev").unwrap();
        let commit = CommitId([0x1b; 32]);
        let hex = "1b".repeat(32);
        let switched = SwitchOutcome::Switched {
            commit,
            report: RebuildReport {
                files_written: 2,
                files_deleted: 1,
                chunks_restored: 40,
            },
            timings: RebuildTimings {
                total: Duration::from_millis(90),
                plan: Duration::from_millis(9),
                discover: Duration::from_millis(8),
                checkout_files: Duration::from_millis(70),
            },
        };
        assert_eq!(
            serde_json::to_string(&switch_payload(&dev, &switched, false)).unwrap(),
            format!(
                r#"{{"branch":"refs/heads/dev","commit":"{hex}","switched":true,"files_written":2,"files_deleted":1,"chunks_restored":40}}"#
            )
        );
        assert_eq!(
            serde_json::to_string(&switch_payload(&dev, &switched, true)).unwrap(),
            format!(
                r#"{{"branch":"refs/heads/dev","commit":"{hex}","switched":true,"files_written":2,"files_deleted":1,"chunks_restored":40,"total_ms":90,"phases":{{"plan_ms":9,"discover_ms":8,"checkout_files_ms":70}}}}"#
            )
        );

        let unborn = SwitchOutcome::AlreadyOn { commit: None };
        assert_eq!(
            serde_json::to_string(&switch_payload(&dev, &unborn, true)).unwrap(),
            r#"{"branch":"refs/heads/dev","commit":null,"switched":false,"files_written":0,"files_deleted":0,"chunks_restored":0}"#
        );
    }

    #[test]
    fn hints_at_a_way_out_only_for_an_incomplete_switch() {
        let incomplete = AppError::SwitchIncomplete {
            branch: "dev".to_owned(),
            source: sekai_storage::StorageError::HeadMoved,
        };
        assert_eq!(
            hint(&incomplete).as_deref(),
            Some(
                "The world now holds branch 'dev'; before committing, rebuild it from HEAD with 'sekai checkout <world> HEAD', or retry the switch"
            )
        );
        assert_eq!(hint(&AppError::NoCommits), None);
    }
}
