//! Shared local credential lookup for commands that talk to a sekai remote.

use anyhow::Context as _;
use reqwest::Url;
use sekai_credential_local::Credential;

/// Where a command gets the session credential `auth login` stored.
///
/// The keyring is synchronous and, on Linux, must not run on a tokio worker
/// thread (see `sekai-credential-local`), so the local implementation hops to
/// a blocking thread. Keeping the lookup behind this seam lets tests hand in
/// a fixed session without a platform secret store, and lets future sources
/// (an environment token for CI, for example) compose without touching the
/// commands that need a credential.
pub(crate) trait CredentialProvider {
    async fn credential(&self, remote: &Url) -> anyhow::Result<Option<Credential>>;
}

/// Credentials written by `sekai auth login`: the OS keyring, or its
/// owner-only fallback file.
pub(crate) struct LocalCredentials;

impl CredentialProvider for LocalCredentials {
    async fn credential(&self, remote: &Url) -> anyhow::Result<Option<Credential>> {
        let remote_name = sekai_credential_local::remote_key(remote);
        let remote = remote.clone();
        tokio::task::spawn_blocking(move || sekai_credential_local::load(&remote))
            .await
            .context("the credential read task failed")?
            .with_context(|| format!("failed to read the credential for {remote_name}"))
    }
}
