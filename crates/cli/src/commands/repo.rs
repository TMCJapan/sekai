//! Repo subcommand execution, DTOs, and output rendering.

use anyhow::Context as _;
use reqwest::Url;
use sekai_app::{RemoteClient as _, RepoRecord, RepoSummary};
use sekai_remote_client_local::LocalRemoteClient;
use sekai_util::{RepoAddress, RepoName};
use serde::Serialize;

use crate::cli::RepoCommand;
use crate::commands::remote::{CredentialProvider, LocalCredentials};
use crate::envelope::envelope_ok;
use crate::style::Styler;

pub async fn run(action: &RepoCommand, style: Styler) -> anyhow::Result<()> {
    match action {
        RepoCommand::Create {
            address,
            description,
            remote,
            json,
        } => {
            create(
                address,
                description.as_deref(),
                remote,
                *json,
                style,
                &LocalCredentials,
            )
            .await
        }
        RepoCommand::List {
            organization,
            remote,
            limit,
            json,
        } => list(organization.as_ref(), remote, *limit, *json, style).await,
    }
}

async fn create(
    address: &RepoAddress,
    description: Option<&str>,
    remote: &Url,
    json: bool,
    style: Styler,
    credentials: &impl CredentialProvider,
) -> anyhow::Result<()> {
    let credential = credentials.credential(remote).await?;
    let client = LocalRemoteClient::server(remote.as_str(), credential)
        .with_context(|| format!("repo create of {address} failed to configure {remote}"))?;
    let record = client
        .create_repo(address, description)
        .await
        .with_context(|| format!("repo create of {address} failed"))?;
    let record = RepoRecordJson::from(record);
    if json {
        println!("{}", envelope_ok("repo", &record)?);
        return Ok(());
    }
    if record.created {
        println!(
            "Created repository {} on {}",
            style.bold(&record.address()),
            remote
        );
    } else {
        println!(
            "Repository {} already exists on {}",
            style.bold(&record.address()),
            remote
        );
    }
    Ok(())
}

/// List repositories, optionally filtered by organization. The API
/// contract carries only the organization filter; `--limit` caps the
/// answer locally until the collection endpoint grows pagination
/// (ADR-0043).
async fn list(
    organization: Option<&RepoName>,
    remote: &Url,
    limit: usize,
    json: bool,
    style: Styler,
) -> anyhow::Result<()> {
    let client = LocalRemoteClient::server(remote.as_str(), None)
        .with_context(|| format!("repo list from {remote} failed to configure the remote"))?;
    let records = client
        .list_repos(organization, limit)
        .await
        .with_context(|| format!("repo list from {remote} failed"))?;
    let records: Vec<RepoSummaryJson> = records.into_iter().map(RepoSummaryJson::from).collect();
    if json {
        println!("{}", envelope_ok("repo", &records)?);
        return Ok(());
    }
    for record in &records {
        let address = style.bold(&record.address());
        match &record.description {
            Some(description) => println!("{address}\t{description}"),
            None => println!("{address}"),
        }
    }
    Ok(())
}

/// The repository record the remote reports, passed through to the JSON
/// envelope unchanged.
#[derive(Serialize)]
struct RepoRecordJson {
    organization: String,
    name: String,
    description: Option<String>,
    created: bool,
}

/// The repository record the remote reports, consumed into the JSON shape.
impl From<RepoRecord> for RepoRecordJson {
    fn from(record: RepoRecord) -> Self {
        Self {
            organization: record.organization.as_str().to_owned(),
            name: record.name.as_str().to_owned(),
            description: record.description,
            created: record.created,
        }
    }
}

impl RepoRecordJson {
    /// The `organization/name` address for human output.
    fn address(&self) -> String {
        format!("{}/{}", self.organization, self.name)
    }
}

/// One repository in the `GET /v1/repos` listing (ADR-0043), consumed into
/// the JSON shape. Unlike [`RepoRecordJson`], it carries no create-only
/// `created` flag.
#[derive(Serialize)]
struct RepoSummaryJson {
    organization: String,
    name: String,
    description: Option<String>,
}

impl From<RepoSummary> for RepoSummaryJson {
    fn from(record: RepoSummary) -> Self {
        Self {
            organization: record.organization.as_str().to_owned(),
            name: record.name.as_str().to_owned(),
            description: record.description,
        }
    }
}

impl RepoSummaryJson {
    /// The `organization/name` address for human output.
    fn address(&self) -> String {
        format!("{}/{}", self.organization, self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_repo_record() {
        let record = RepoRecordJson {
            organization: "my-org".to_owned(),
            name: "my-project".to_owned(),
            description: Some("My new repository".to_owned()),
            created: true,
        };
        assert_eq!(
            serde_json::to_string(&record).unwrap(),
            r#"{"organization":"my-org","name":"my-project","description":"My new repository","created":true}"#
        );
        assert_eq!(record.address(), "my-org/my-project");
    }

    #[test]
    fn renders_repo_summary() {
        let record = RepoSummaryJson {
            organization: "my-org".to_owned(),
            name: "my-project".to_owned(),
            description: Some("My new repository".to_owned()),
        };
        assert_eq!(
            serde_json::to_string(&record).unwrap(),
            r#"{"organization":"my-org","name":"my-project","description":"My new repository"}"#
        );
        assert_eq!(record.address(), "my-org/my-project");
        let record = RepoSummaryJson {
            organization: "my-org".to_owned(),
            name: "my-project".to_owned(),
            description: None,
        };
        assert_eq!(
            serde_json::to_string(&record).unwrap(),
            r#"{"organization":"my-org","name":"my-project","description":null}"#
        );
    }
}
