//! Repo subcommand execution, DTOs, and output rendering.

use std::path::Path;

use anyhow::{Context as _, bail};
use reqwest::Url;
use sekai_app::SekaiStoreOpener as _;
use sekai_storage_local::LocalStore;
use sekai_storage_local::config::ConfigKey;
use sekai_util::{RepoAddress, RepoName};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::cli::{RepoAddressArg, RepoCommand};
use crate::envelope::envelope_ok;
use crate::style::Styler;

pub async fn run(store: &str, action: &RepoCommand, style: Styler) -> anyhow::Result<()> {
    match action {
        RepoCommand::Create {
            address,
            description,
            remote,
            json,
        } => create(store, address, description.as_deref(), remote, *json, style).await,
        RepoCommand::List {
            organization,
            remote,
            limit,
            json,
        } => list(store, organization.as_ref(), remote, *limit, *json, style).await,
    }
}

async fn create(
    store: &str,
    address: &RepoAddressArg,
    description: Option<&str>,
    remote: &Url,
    json: bool,
    style: Styler,
) -> anyhow::Result<()> {
    let address = resolve_address(store, address).await?;
    let request = CreateRepoRequest {
        organization: address.organization().as_str(),
        name: address.name().as_str(),
        description,
    };
    let response = client()?
        .post(repos_endpoint(remote)?)
        .json(&request)
        .send()
        .await
        .with_context(|| format!("repo create of {address} failed to reach {remote}"))?;
    let record: RepoRecord = response_json(response, &format!("repo create of {address}")).await?;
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

/// Resolve a bare repository name against the configured `user.name`.
/// An explicit `organization/name` never reads the store.
async fn resolve_address(store: &str, address: &RepoAddressArg) -> anyhow::Result<RepoAddress> {
    let name = match address {
        RepoAddressArg::Address(address) => return Ok(address.clone()),
        RepoAddressArg::Name(name) => name,
    };
    let Some(user_name) = configured_user_name(store).await? else {
        bail!(
            "repository address {name} names no organization and config key 'user.name' is not set; \
             run `sekai config user.name <name>` or spell the address as organization/name"
        );
    };
    Ok(RepoAddress::new(
        configured_organization(&user_name)?,
        name.clone(),
    ))
}

/// The store's `user.name`, or `None` when no store or key exists.
async fn configured_user_name(store: &str) -> anyhow::Result<Option<String>> {
    // Keep explicit repository operations store-free: only a bare name or
    // an unrestricted listing needs the configured identity.
    if !sekai_storage_local::local_store_exists(store) && !Path::new(store).is_file() {
        return Ok(None);
    }
    let opened = LocalStore::open(store)
        .await
        .with_context(|| format!("open of {store} failed"))?;
    let config = opened
        .read_config()
        .with_context(|| format!("config read for {store} failed"))?;
    Ok(config.get(ConfigKey::UserName).map(str::to_owned))
}

/// Validate `user.name` as the organization component of an address.
fn configured_organization(user_name: &str) -> anyhow::Result<RepoName> {
    RepoName::parse(user_name).with_context(|| {
        format!(
            "configured user.name {user_name:?} is not a valid organization; \
             set it with `sekai config user.name <name>`"
        )
    })
}

/// List repositories, optionally filtered by organization. The API
/// contract carries only the organization filter; `--limit` caps the
/// answer locally until the collection endpoint grows pagination
/// (ADR-0043). Without an explicit organization, the configured
/// `user.name` limits the listing to the user's repositories.
async fn list(
    store: &str,
    organization: Option<&RepoName>,
    remote: &Url,
    limit: usize,
    json: bool,
    style: Styler,
) -> anyhow::Result<()> {
    let organization = match organization {
        Some(organization) => Some(organization.clone()),
        None => configured_user_name(store)
            .await?
            .map(|user_name| configured_organization(&user_name))
            .transpose()?,
    };
    let mut endpoint = repos_endpoint(remote)?;
    if let Some(organization) = &organization {
        endpoint
            .query_pairs_mut()
            .append_pair("organization", organization.as_str());
    }
    let response = client()?
        .get(endpoint)
        .send()
        .await
        .with_context(|| format!("repo list from {remote} failed to reach the remote"))?;
    let mut records: Vec<RepoSummary> =
        response_json(response, &format!("repo list from {remote}")).await?;
    if limit > 0 {
        records.truncate(limit);
    }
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

/// Decode a successful response body, or turn the remote's error body
/// into the command's context chain.
async fn response_json<T: DeserializeOwned>(
    response: reqwest::Response,
    operation: &str,
) -> anyhow::Result<T> {
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        let message = match serde_json::from_str::<RemoteError>(&body) {
            Ok(err) => format!("{} ({})", err.message, err.code),
            Err(_) => body,
        };
        anyhow::bail!("{operation} failed (HTTP {status}): {message}");
    }
    response
        .json()
        .await
        .with_context(|| format!("{operation} got an unreadable response"))
}

/// HTTP client for the remote API. reqwest's `rustls-no-provider`
/// feature leaves the crypto provider to the binary (ADR-0042): install
/// ring's once per process; a repeated install is a no-op.
fn client() -> anyhow::Result<reqwest::Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .context("failed to build the HTTP client")
}

/// The collection endpoint under the remote's base URL. A trailing
/// slash keeps `join` from dropping the base's last path segment, so a
/// reverse-proxied base like `http://host/sekai` works too.
fn repos_endpoint(base: &Url) -> anyhow::Result<Url> {
    let mut base = base.clone();
    if !base.path().ends_with('/') {
        base.set_path(&format!("{}/", base.path()));
    }
    base.join("v1/repos").context("invalid remote URL")
}

/// `POST /v1/repos` request body (ADR-0042). An absent description is
/// omitted, not sent as null.
#[derive(Serialize)]
struct CreateRepoRequest<'a> {
    organization: &'a str,
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
}

/// The repository record the remote reports, passed through to the JSON
/// envelope unchanged.
#[derive(Deserialize, Serialize)]
struct RepoRecord {
    organization: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
    created: bool,
}

impl RepoRecord {
    /// The `organization/name` address for human output.
    fn address(&self) -> String {
        format!("{}/{}", self.organization, self.name)
    }
}

/// One repository in the `GET /v1/repos` listing (ADR-0043). Unlike
/// [`RepoRecord`], it carries no create-only `created` flag.
#[derive(Deserialize, Serialize)]
struct RepoSummary {
    organization: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
}

impl RepoSummary {
    /// The `organization/name` address for human output.
    fn address(&self) -> String {
        format!("{}/{}", self.organization, self.name)
    }
}

/// The remote's error body: HTTP status plus one `{"code", "message"}`
/// shape (ADR-0041).
#[derive(Deserialize)]
struct RemoteError {
    code: String,
    message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_create_request() {
        let request = CreateRepoRequest {
            organization: "my-org",
            name: "my-project",
            description: Some("My new repository"),
        };
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"organization":"my-org","name":"my-project","description":"My new repository"}"#
        );
        let request = CreateRepoRequest {
            organization: "my-org",
            name: "my-project",
            description: None,
        };
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"organization":"my-org","name":"my-project"}"#
        );
    }

    #[test]
    fn renders_repo_record() {
        let record = RepoRecord {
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
        let record = RepoSummary {
            organization: "my-org".to_owned(),
            name: "my-project".to_owned(),
            description: Some("My new repository".to_owned()),
        };
        assert_eq!(
            serde_json::to_string(&record).unwrap(),
            r#"{"organization":"my-org","name":"my-project","description":"My new repository"}"#
        );
        assert_eq!(record.address(), "my-org/my-project");
        let record = RepoSummary {
            organization: "my-org".to_owned(),
            name: "my-project".to_owned(),
            description: None,
        };
        assert_eq!(
            serde_json::to_string(&record).unwrap(),
            r#"{"organization":"my-org","name":"my-project","description":null}"#
        );
    }

    #[test]
    fn reads_the_remote_error_body() {
        let err: RemoteError =
            serde_json::from_str(r#"{"code":"invalid_name","message":"bad name"}"#).unwrap();
        assert_eq!(err.code, "invalid_name");
        assert_eq!(err.message, "bad name");
    }

    #[test]
    fn joins_the_collection_endpoint_onto_the_base() {
        for (base, expected) in [
            ("http://localhost:8787", "http://localhost:8787/v1/repos"),
            ("http://localhost:8787/", "http://localhost:8787/v1/repos"),
            ("http://host/sekai", "http://host/sekai/v1/repos"),
            ("https://host/sekai/", "https://host/sekai/v1/repos"),
        ] {
            let base = Url::parse(base).unwrap();
            assert_eq!(repos_endpoint(&base).unwrap().as_str(), expected);
        }
    }
}
