//! Fetch subcommand execution.
//!
//! Resolves the selected registered remote(s), initializes a
//! [`LocalRemoteClient`] with each remote's base URI, repository, and stored
//! credential, and hands it to `sekai-app` through the `RemoteClient` trait.
//! This module owns selection and output rendering only.

use anyhow::{Context as _, bail};
use reqwest::Url;
use sekai_app::{FetchOptions, FetchReport, RefKind, RemoteName, SekaiInstance};
use sekai_remote_client_local::LocalRemoteClient;
use sekai_storage_local::LocalStore;
use serde::Serialize;

use crate::cli::FetchArgs;
use crate::commands::remote::{CredentialProvider, LocalCredentials};
use crate::envelope::envelope_ok;
use crate::style::Styler;

type Instance = SekaiInstance<LocalStore>;

/// Download objects and remote-tracking refs from a remote.
pub async fn run(store: &str, args: &FetchArgs, style: Styler) -> anyhow::Result<()> {
    let mut instance = Instance::open(store).await?;
    let remotes = if args.all {
        instance
            .list_remotes()
            .await
            .context("fetch --all failed to list remotes")?
    } else {
        let name = match &args.remote {
            Some(name) => name.clone(),
            None => RemoteName::parse("origin").context("invalid default remote name")?,
        };
        match instance
            .lookup_remote(&name)
            .await
            .with_context(|| format!("fetch of remote {name} failed"))?
        {
            Some(remote) => vec![remote],
            None => bail!("no remote named '{name}'; add one with `sekai remote add`"),
        }
    };

    let options = FetchOptions {
        refspecs: args.refspecs.clone(),
        tags: args.tags,
        no_tags: args.no_tags,
        force: args.force,
        prune: args.prune,
        dry_run: args.dry_run,
    };
    let mut reports = Vec::with_capacity(remotes.len());
    let mut failures = Vec::new();
    for remote in &remotes {
        match fetch_remote(&mut instance, remote, &options).await {
            Ok(report) => reports.push(report),
            Err(err) => {
                failures.push(err.context(format!("fetch from remote {} failed", remote.name)));
            }
        }
    }

    if args.json {
        if !failures.is_empty() {
            return Err(combine_failures(failures));
        }
        if args.all {
            let payload: Vec<FetchRemoteJson> = reports.iter().map(FetchRemoteJson::from).collect();
            println!("{}", envelope_ok("fetch", &payload)?);
        } else if let Some(report) = reports.first() {
            println!("{}", envelope_ok("fetch", &FetchRemoteJson::from(report))?);
        } else {
            println!("{}", envelope_ok("fetch", &Vec::<FetchRemoteJson>::new())?);
        }
        return Ok(());
    }
    if !args.quiet {
        render_fetch_reports(&reports, args.verbose, style);
    }
    if !failures.is_empty() {
        return Err(combine_failures(failures));
    }
    Ok(())
}

fn combine_failures(mut failures: Vec<anyhow::Error>) -> anyhow::Error {
    if failures.len() == 1 {
        return failures.remove(0);
    }
    let details: Vec<String> = failures
        .iter()
        .map(|failure| format!("{failure:#}"))
        .collect();
    anyhow::anyhow!(
        "fetch failed for {} remotes:\n{}",
        failures.len(),
        details.join("\n")
    )
}

async fn fetch_remote(
    instance: &mut Instance,
    remote: &sekai_app::Remote,
    options: &FetchOptions,
) -> anyhow::Result<FetchReport> {
    let base = Url::parse(&remote.base_uri)
        .with_context(|| format!("remote {} has an invalid base URI", remote.name))?;
    let credential = LocalCredentials.credential(&base).await?;
    let client = LocalRemoteClient::from_remote(remote, credential)?;
    Ok(instance.fetch(remote, &client, options).await?)
}

/// Short commit display for human output.
fn short_commit(commit: sekai_app::CommitId) -> String {
    commit.to_string()[..7].to_owned()
}

/// Render fetch reports as human output, shared by `fetch` and `clone`.
pub(super) fn render_fetch_reports(reports: &[FetchReport], verbose: bool, style: Styler) {
    for report in reports {
        let mut lines = Vec::new();
        for change in &report.changes {
            let unchanged = change.old == Some(change.new);
            if unchanged && !verbose {
                continue;
            }
            let destination = style.bold(change.destination.name.as_str());
            let source = style.bold(change.source.name.as_str());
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
        for prune in &report.pruned {
            lines.push(format!(
                " - [deleted]         (none) -> {}",
                style.bold(prune.name.name.as_str())
            ));
        }
        if lines.is_empty() {
            continue;
        }
        let prefix = if report.dry_run { "(dry run) " } else { "" };
        let header = format!(
            "{prefix}From {}/v1/repos/{}",
            report.remote.base_uri.trim_end_matches('/'),
            report.remote.repo
        );
        println!("{}", style.bold(&header));
        for line in lines {
            println!("{line}");
        }
    }
}

/// JSON payload for one remote's fetch report.
#[derive(Serialize)]
struct FetchRemoteJson {
    remote: String,
    refs: Vec<FetchRefJson>,
    pruned: Vec<PrunedJson>,
}

#[derive(Serialize)]
struct FetchRefJson {
    name: String,
    commit: String,
    previous: Option<String>,
}

#[derive(Serialize)]
struct PrunedJson {
    name: String,
    commit: String,
}

impl From<&FetchReport> for FetchRemoteJson {
    fn from(report: &FetchReport) -> Self {
        Self {
            remote: report.remote.name.to_string(),
            refs: report
                .changes
                .iter()
                .filter(|change| change.old != Some(change.new))
                .map(|change| FetchRefJson {
                    name: change.destination.full_name(),
                    commit: change.new.to_string(),
                    previous: change.old.map(|old| old.to_string()),
                })
                .collect(),
            pruned: report
                .pruned
                .iter()
                .map(|prune| PrunedJson {
                    name: prune.name.full_name(),
                    commit: prune.commit.to_string(),
                })
                .collect(),
        }
    }
}
