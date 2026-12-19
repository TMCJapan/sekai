//! Clone subcommand execution, DTOs, and output rendering.
//!
//! Clone composes the existing repository setup steps into one command:
//! initialize a store, register the remote (default `origin`), fetch its
//! refs, activate the remote's active branch (or the one named with
//! `--branch`) as a local branch, and rebuild the world from its tip.
//! Host filesystem setup and output rendering live here; store and ref
//! mutations go through `sekai-app`.

use anyhow::{Context as _, bail};
use reqwest::Url;
use sekai_app::{
    CommitId, DEFAULT_REF_NAME, FetchOptions, FetchReport, RebuildOptions, RebuildReport, Ref,
    RefKind, RefName, RemoteName, RemoteRef, RepoAddress, Scope, SekaiInstance,
};
use sekai_platform::thread::ThreadRunner as _;
use sekai_platform::time::{Clock as _, Timer as _};
use sekai_remote_client_local::{LocalRemoteClient, canonical_base_uri};
use sekai_storage_local::LocalStore;
use sekai_world_local::HostWorldTree;
use serde::Serialize;
use std::path::{Path, PathBuf};

use super::progress::Bars;
use crate::cli::CloneArgs;
use crate::commands::remote::{CredentialProvider, LocalCredentials};
use crate::envelope::envelope_ok;
use crate::runner::OsThread;
use crate::style::Styler;
use crate::time::OsTime;

type Instance = SekaiInstance<LocalStore, OsThread, OsTime>;

/// Clone a hosted repository into a new directory.
pub async fn run(global_store: &str, args: &CloneArgs, style: Styler) -> anyhow::Result<()> {
    let (base, repo) = args
        .repository
        .resolve(args.remote.as_ref())
        .map_err(anyhow::Error::msg)?;
    let directory = args
        .directory
        .clone()
        .unwrap_or_else(|| PathBuf::from(args.repository.default_directory()));
    if directory.as_os_str().is_empty() {
        bail!("destination path must not be empty");
    }
    if directory.exists() {
        if !directory.is_dir() {
            bail!("destination path '{}' already exists", directory.display());
        }
        let mut entries = std::fs::read_dir(&directory)
            .with_context(|| format!("failed to read destination {}", directory.display()))?;
        if entries.next().is_some() {
            bail!(
                "destination path '{}' already exists and is not an empty directory",
                directory.display()
            );
        }
    }

    let explicit_store = global_store != ".sekai";
    let store_path = if explicit_store {
        PathBuf::from(global_store)
    } else {
        directory.join(".sekai")
    };
    if sekai_storage_local::local_store_exists(&store_path) {
        bail!("store '{}' already exists", store_path.display());
    }
    if explicit_store && store_path.exists() {
        if !store_path.is_dir() {
            bail!("store path '{}' already exists", store_path.display());
        }
        let mut entries = std::fs::read_dir(&store_path)
            .with_context(|| format!("failed to read store path {}", store_path.display()))?;
        if entries.next().is_some() {
            bail!(
                "store path '{}' already exists and is not an empty directory",
                store_path.display()
            );
        }
    }

    let created_destination = !directory.exists();
    let created_store = !store_path.exists();
    if created_destination {
        std::fs::create_dir_all(&directory)
            .with_context(|| format!("failed to create destination {}", directory.display()))?;
    }
    if !args.output.json && !args.quiet {
        println!(
            "Cloning into '{}'...",
            style.bold(&directory.display().to_string())
        );
    }

    let result = clone_into(&store_path, &directory, &base, repo, args, style).await;
    if result.is_err() {
        if created_store && store_path != directory && store_path.is_dir() {
            let _ = std::fs::remove_dir_all(&store_path);
        }
        if created_destination && directory.is_dir() {
            let _ = std::fs::remove_dir_all(&directory);
        }
    }
    result
}

async fn clone_into(
    store_path: impl AsRef<Path>,
    world_path: impl AsRef<Path>,
    base: &Url,
    repo: RepoAddress,
    args: &CloneArgs,
    style: Styler,
) -> anyhow::Result<()> {
    let store_path = store_path.as_ref();
    let world_path = world_path.as_ref();
    let total_started = OsTime.timer();
    let init_started = OsTime.timer();
    let store = store_path.display().to_string();
    let mut instance = Instance::init_with(store_path, OsThread::new(args.jobs), OsTime)
        .await
        .with_context(|| format!("init of {store} failed"))?;
    let init_dt = init_started.stop();

    let origin = args.origin.clone();
    let remote_started = OsTime.timer();
    let remote = instance
        .add_remote(origin.clone(), repo.clone(), canonical_base_uri(base))
        .await
        .with_context(|| format!("clone failed to add remote {origin}"))?;
    let remote_dt = remote_started.stop();

    let base = Url::parse(&remote.base_uri)
        .with_context(|| format!("remote {} has an invalid base URI", remote.name))?;
    let credential = LocalCredentials.credential(&base).await?;
    let client = LocalRemoteClient::from_remote(&remote, credential)?;
    let fetch_started = OsTime.timer();
    let options = FetchOptions {
        refspecs: Vec::new(),
        tags: false,
        no_tags: args.no_tags,
        force: false,
        prune: false,
        dry_run: false,
    };
    let (fetch_report, advertised) = instance
        .fetch_advertised(&remote, &client, &options)
        .await
        .with_context(|| format!("fetch from remote {} failed", remote.name))?;
    let fetch_dt = fetch_started.stop();

    let selected = select_branch(&advertised, args.branch.as_ref(), &remote.name)?;
    let (branch, commit) = match selected {
        Some((branch, commit)) => {
            instance
                .activate_branch(branch.clone(), commit)
                .await
                .with_context(|| format!("failed to activate branch {branch}"))?;
            (Some(branch), Some(commit))
        }
        None => (None, None),
    };

    let mut rebuild_report = RebuildReport::default();
    let mut checked_out = false;
    let checkout_started = OsTime.timer();
    if let (Some(commit), false) = (commit, args.no_checkout) {
        let mut world = HostWorldTree::new(world_path)
            .with_context(|| format!("failed to inspect world {}", world_path.display()))?;
        let bars = Bars::new(args.output.progress && !args.quiet);
        let (report, _timings) = instance
            .world_mut(&mut world)
            .checkout(commit, RebuildOptions::default(), Scope::World, &bars)
            .await
            .with_context(|| format!("checkout of {} failed", world_path.display()))?;
        rebuild_report = report;
        checked_out = true;
    }
    let checkout_dt = checkout_started.stop();
    let total_dt = total_started.stop();

    if args.output.json {
        let payload = CloneJson {
            store,
            world: world_path.display().to_string(),
            remote: remote.name.to_string(),
            repo: remote.repo.to_string(),
            base_uri: remote.base_uri,
            branch: branch
                .as_ref()
                .map(|branch| Ref::branch(branch.clone()).full_name()),
            commit: commit.map(|commit| commit.to_string()),
            checked_out,
            files_written: rebuild_report.files_written,
            files_deleted: rebuild_report.files_deleted,
            chunks_restored: rebuild_report.chunks_restored,
            timing: args.output.timing.then_some(CloneTiming {
                total_ms: total_dt.as_millis(),
                phases: ClonePhases {
                    init_ms: init_dt.as_millis(),
                    remote_ms: remote_dt.as_millis(),
                    fetch_ms: fetch_dt.as_millis(),
                    checkout_ms: checkout_dt.as_millis(),
                },
            }),
        };
        println!("{}", envelope_ok("clone", &payload)?);
        return Ok(());
    }

    if !args.quiet {
        render_fetch(&fetch_report, args.verbose);
        match (&branch, commit) {
            (Some(branch), Some(commit)) if checked_out => {
                println!(
                    "Checked out branch {} at commit {}: {} files rewritten, {} files deleted, {} chunks restored",
                    style.bold(branch.as_str()),
                    style.bold(&commit.to_string()),
                    rebuild_report.files_written,
                    rebuild_report.files_deleted,
                    rebuild_report.chunks_restored
                );
                if args.output.timing {
                    print_clone_timing(
                        &timings_json(
                            total_dt.as_millis(),
                            &init_dt,
                            &remote_dt,
                            &fetch_dt,
                            &checkout_dt,
                        ),
                        style,
                    );
                }
            }
            (Some(branch), Some(commit)) => {
                println!(
                    "Prepared branch {} at commit {} (no checkout)",
                    style.bold(branch.as_str()),
                    style.bold(&commit.to_string())
                );
                if args.output.timing {
                    print_clone_timing(
                        &timings_json(
                            total_dt.as_millis(),
                            &init_dt,
                            &remote_dt,
                            &fetch_dt,
                            &checkout_dt,
                        ),
                        style,
                    );
                }
            }
            _ => {
                println!(
                    "Cloned empty repository into {}",
                    style.bold(&world_path.display().to_string())
                );
            }
        }
    }
    Ok(())
}

/// The branch to activate: the requested one, the remote's marked active
/// branch, the default branch, or the first advertised branch, in that
/// order. An empty remote selects none.
fn select_branch(
    advertised: &[RemoteRef],
    requested: Option<&RefName>,
    remote: &RemoteName,
) -> anyhow::Result<Option<(RefName, CommitId)>> {
    let branch_of = |entry: &RemoteRef| {
        (entry.name.kind == RefKind::Branch).then(|| (entry.name.name.clone(), entry.commit))
    };
    if let Some(requested) = requested {
        return advertised
            .iter()
            .filter_map(branch_of)
            .find(|(name, _)| name == requested)
            .map(Some)
            .ok_or_else(|| anyhow::anyhow!("remote branch '{requested}' not found in {remote}"));
    }
    if let Some(active) = advertised
        .iter()
        .find(|entry| entry.name.kind == RefKind::Branch && entry.active)
    {
        return Ok(Some((active.name.name.clone(), active.commit)));
    }
    if let Some(main) = advertised
        .iter()
        .filter_map(branch_of)
        .find(|(name, _)| name.as_str() == DEFAULT_REF_NAME)
    {
        return Ok(Some(main));
    }
    Ok(advertised.iter().find_map(branch_of))
}

/// Short commit display for fetch-ref lines, matching `sekai fetch`.
fn short_commit(commit: CommitId) -> String {
    commit.to_string()[..7].to_owned()
}

fn render_fetch(report: &FetchReport, verbose: bool) {
    let mut lines = Vec::new();
    for change in &report.changes {
        let unchanged = change.old == Some(change.new);
        if unchanged && !verbose {
            continue;
        }
        let destination = change.destination.name.as_str();
        let source = change.source.name.as_str();
        if unchanged {
            lines.push(format!(" = [up to date]      {source} -> {destination}"));
            continue;
        }
        let verb = if change.destination.kind == RefKind::Tag {
            "tag"
        } else {
            "branch"
        };
        match change.old {
            None => lines.push(format!(" * [new {verb}]      {source} -> {destination}")),
            Some(old) => lines.push(format!(
                "   {}..{}  {source} -> {destination}",
                short_commit(old),
                short_commit(change.new)
            )),
        }
    }
    if lines.is_empty() {
        return;
    }
    println!(
        "From {}/v1/repos/{}",
        report.remote.base_uri.trim_end_matches('/'),
        report.remote.repo
    );
    for line in lines {
        println!("{line}");
    }
}

/// A clone as JSON reports it.
#[derive(Serialize)]
struct CloneJson {
    store: String,
    world: String,
    remote: String,
    repo: String,
    base_uri: String,
    branch: Option<String>,
    commit: Option<String>,
    checked_out: bool,
    files_written: usize,
    files_deleted: usize,
    chunks_restored: usize,
    #[serde(flatten)]
    timing: Option<CloneTiming>,
}

#[derive(Serialize)]
struct CloneTiming {
    total_ms: u128,
    phases: ClonePhases,
}

#[allow(clippy::struct_field_names)]
#[derive(Serialize)]
struct ClonePhases {
    init_ms: u128,
    remote_ms: u128,
    fetch_ms: u128,
    checkout_ms: u128,
}

const fn timings_json(
    total_ms: u128,
    init: &std::time::Duration,
    remote: &std::time::Duration,
    fetch: &std::time::Duration,
    checkout: &std::time::Duration,
) -> CloneTiming {
    CloneTiming {
        total_ms,
        phases: ClonePhases {
            init_ms: init.as_millis(),
            remote_ms: remote.as_millis(),
            fetch_ms: fetch.as_millis(),
            checkout_ms: checkout.as_millis(),
        },
    }
}

fn print_clone_timing(timing: &CloneTiming, style: Styler) {
    println!(
        "{}",
        style.dim(&format!(
            "timing total={}ms init={}ms remote={}ms fetch={}ms checkout={}ms",
            timing.total_ms,
            timing.phases.init_ms,
            timing.phases.remote_ms,
            timing.phases.fetch_ms,
            timing.phases.checkout_ms,
        ))
    );
}
