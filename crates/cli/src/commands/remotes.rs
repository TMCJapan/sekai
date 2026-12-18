//! Remote subcommand execution, DTOs, and output rendering.

use anyhow::Context as _;
use sekai_app::{Remote, SekaiInstance};
use sekai_storage_local::LocalStore;
use serde::Serialize;

use crate::cli::RemoteCommand;
use crate::envelope::envelope_ok;
use crate::style::Styler;
use sekai_remote_client_local::canonical_base_uri;

type Instance = SekaiInstance<LocalStore>;

pub async fn run(store: &str, action: &RemoteCommand, style: Styler) -> anyhow::Result<()> {
    let mut instance = Instance::open(store).await?;
    match action {
        RemoteCommand::Add {
            name,
            repo,
            remote,
            json,
        } => {
            let record = instance
                .add_remote(name.clone(), repo.clone(), canonical_base_uri(remote))
                .await?;
            if *json {
                println!("{}", envelope_ok("remote", &RemoteJson::from(&record))?);
                return Ok(());
            }
            println!(
                "Added remote {} ({} at {})",
                style.bold(record.name.as_str()),
                record.repo,
                record.base_uri
            );
        }
        RemoteCommand::List { json } => {
            let remotes = instance
                .list_remotes()
                .await
                .with_context(|| format!("remote list for {store} failed"))?;
            if *json {
                let listed: Vec<RemoteJson> = remotes.iter().map(RemoteJson::from).collect();
                println!("{}", envelope_ok("remote", &listed)?);
                return Ok(());
            }
            for record in &remotes {
                println!(
                    "{}\t{}\t{}",
                    style.bold(record.name.as_str()),
                    record.repo,
                    record.base_uri
                );
            }
        }
    }
    Ok(())
}

/// A remote as the store keeps it: its local name, repository address,
/// and canonical server base URI.
#[derive(Serialize)]
struct RemoteJson {
    name: String,
    repo: String,
    base_uri: String,
}

impl From<&Remote> for RemoteJson {
    fn from(record: &Remote) -> Self {
        Self {
            name: record.name.as_str().to_owned(),
            repo: record.repo.to_string(),
            base_uri: record.base_uri.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sekai_app::{RemoteName, RepoAddress};

    fn record() -> Remote {
        Remote::new(
            RemoteName::parse("origin").unwrap(),
            RepoAddress::parse("foo/bar").unwrap(),
            "https://example.com".to_owned(),
        )
    }

    #[test]
    fn renders_remote_payloads() {
        assert_eq!(
            serde_json::to_string(&RemoteJson::from(&record())).unwrap(),
            r#"{"name":"origin","repo":"foo/bar","base_uri":"https://example.com"}"#
        );
    }
}
