//! Push subcommand execution.
//!
//! Resolves the selected registered remote, initializes a
//! [`LocalRemoteClient`] with the remote's base URI, repository, and stored
//! credential, and hands it to `sekai-app` through the `RemoteClient` trait.
//! This module owns remote lookup and output rendering only.

use anyhow::{Context as _, bail};
use reqwest::Url;
use sekai_app::{PushReport, RefKind, RemoteName, SekaiInstance};
use sekai_remote_client_local::LocalRemoteClient;
use sekai_storage_local::LocalStore;
use serde::Serialize;

use crate::cli::PushArgs;
use crate::commands::remote::{CredentialProvider, LocalCredentials};
use crate::envelope::envelope_ok;
use crate::style::Styler;

type Instance = SekaiInstance<LocalStore>;

/// Push selected refs and objects to a remote.
pub async fn run(store: &str, args: &PushArgs, style: Styler) -> anyhow::Result<()> {
    let mut instance = Instance::open(store).await?;
    let name = match &args.remote {
        Some(name) => name.clone(),
        None => RemoteName::parse("origin").context("invalid default remote name")?,
    };
    let Some(remote) = instance
        .lookup_remote(&name)
        .await
        .with_context(|| format!("push to remote {name} failed"))?
    else {
        bail!("no remote named '{name}'; add one with `sekai remote add`");
    };
    let base = Url::parse(&remote.base_uri)
        .with_context(|| format!("remote {} has an invalid base URI", remote.name))?;
    let credential = LocalCredentials.credential(&base).await?;
    let client = LocalRemoteClient::from_remote(&remote, credential)?;
    let options = sekai_app::PushOptions {
        refspecs: args.refspecs.clone(),
        force: args.force,
        delete: args.delete,
        tags: args.tags,
        all: args.all,
        dry_run: args.dry_run,
    };
    let report = instance
        .push(&remote, &client, &options)
        .await
        .with_context(|| format!("push to remote {} failed", remote.name))?;

    if args.json {
        println!("{}", envelope_ok("push", &PushJson::from(&report))?);
        return Ok(());
    }
    if !args.quiet {
        render_human(&report, args, style);
    }
    Ok(())
}

/// Short commit display for human output.
fn short_commit(commit: sekai_app::CommitId) -> String {
    let text = commit.to_string();
    text.get(..7).unwrap_or(&text).to_owned()
}

fn source_label(change: &sekai_app::PushChange) -> String {
    match (&change.source, change.new, change.old) {
        (Some(source), _, _) => source.name.as_str().to_owned(),
        (None, Some(new), _) => short_commit(new),
        (None, None, Some(old)) => short_commit(old),
        (None, None, None) => String::new(),
    }
}

fn render_human(report: &PushReport, args: &PushArgs, style: Styler) {
    let mut lines = Vec::new();
    for change in &report.changes {
        let unchanged = change.old == change.new;
        if unchanged && !args.verbose {
            continue;
        }
        let destination = style.bold(change.destination.name.as_str());
        let source = style.bold(&source_label(change));
        if unchanged {
            lines.push(format!(" = [up to date]      {source} -> {destination}"));
            continue;
        }
        let Some(new) = change.new else {
            lines.push(format!(" - [deleted]         {destination}"));
            continue;
        };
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
                short_commit(new)
            )),
        }
    }
    if lines.is_empty() {
        println!("Everything up-to-date");
        return;
    }
    let prefix = if report.dry_run { "(dry run) " } else { "" };
    let header = format!(
        "{prefix}To {}/v1/repos/{}",
        report.remote.base_uri.trim_end_matches('/'),
        report.remote.repo
    );
    println!("{}", style.bold(&header));
    for line in lines {
        println!("{line}");
    }
}

/// JSON payload for a push report.
#[derive(Serialize)]
struct PushJson {
    remote: String,
    refs: Vec<PushRefJson>,
    deleted: Vec<DeletedJson>,
}

#[derive(Serialize)]
struct PushRefJson {
    name: String,
    commit: String,
    previous: Option<String>,
}

#[derive(Serialize)]
struct DeletedJson {
    name: String,
    commit: String,
}

impl From<&PushReport> for PushJson {
    fn from(report: &PushReport) -> Self {
        let mut refs = Vec::new();
        let mut deleted = Vec::new();
        for change in &report.changes {
            if change.old == change.new {
                continue;
            }
            match change.new {
                Some(commit) => refs.push(PushRefJson {
                    name: change.destination.full_name(),
                    commit: commit.to_string(),
                    previous: change.old.map(|old| old.to_string()),
                }),
                None => {
                    if let Some(old) = change.old {
                        deleted.push(DeletedJson {
                            name: change.destination.full_name(),
                            commit: old.to_string(),
                        });
                    }
                }
            }
        }
        Self {
            remote: report.remote.name.to_string(),
            refs,
            deleted,
        }
    }
}
