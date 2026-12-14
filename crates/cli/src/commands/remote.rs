//! Shared HTTP plumbing for commands that talk to a sekai remote.

use anyhow::{Context as _, bail};
use reqwest::Url;
use sekai_credential_local::Credential;
use sekai_platform::time::Clock as _;

use crate::commands::format_time_ms;
use crate::time::OsTime;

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

/// Attach the stored session as a bearer token. A missing or locally expired
/// credential fails before the request with the same repair as `auth status`:
/// sign in again for this remote.
pub(crate) async fn authorize(
    request: reqwest::RequestBuilder,
    remote: &Url,
    credentials: &impl CredentialProvider,
) -> anyhow::Result<reqwest::RequestBuilder> {
    let remote_name = sekai_credential_local::remote_key(remote);
    let Some(credential) = credentials.credential(remote).await? else {
        bail!("not logged in to {remote_name}; run `sekai auth login --remote {remote_name}`");
    };
    let now_ms = OsTime
        .now_ms()
        .and_then(|millis| i64::try_from(millis).ok())
        .context("the system clock is unreadable")?;
    if credential.expires_at_ms <= now_ms {
        bail!(
            "the stored credential for {remote_name} expired at {}; \
             run `sekai auth login --remote {remote_name}` again",
            format_time_ms(credential.expires_at_ms)
        );
    }
    Ok(request.bearer_auth(credential.token))
}

/// HTTP client for the remote API. reqwest's `rustls-no-provider`
/// feature leaves the crypto provider to the binary (ADR-0042): install
/// ring's once per process; a repeated install is a no-op.
///
/// ring's provider constructor is deprecated because ring lacks
/// post-quantum key exchange; ring stays because `aws-lc-rs` needs cmake
/// on every release target.
#[expect(deprecated, reason = "ring is kept for cc-only builds; see ADR-0042")]
pub(crate) fn client() -> anyhow::Result<reqwest::Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .context("failed to build the HTTP client")
}

/// Canonical base URI stored for a remote: the normalized origin plus the
/// path without trailing slashes. Query and fragment never identify a
/// server base, and every spelling of one base stores the same string.
pub(crate) fn base_uri(remote: &Url) -> String {
    let mut base = remote.origin().ascii_serialization();
    base.push_str(remote.path().trim_end_matches('/'));
    base
}

/// An endpoint under the remote's base URL. A trailing slash keeps `join`
/// from dropping the base's last path segment, so a reverse-proxied base
/// like `http://host/sekai` works too.
pub(crate) fn endpoint(base: &Url, path: &str) -> anyhow::Result<Url> {
    let mut base = base.clone();
    if !base.path().ends_with('/') {
        base.set_path(&format!("{}/", base.path()));
    }
    base.join(path).context("invalid remote URL")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(Option<Credential>);

    impl CredentialProvider for Fixed {
        fn credential(
            &self,
            _: &Url,
        ) -> impl std::future::Future<Output = anyhow::Result<Option<Credential>>> {
            std::future::ready(Ok(self.0.clone()))
        }
    }

    fn remote() -> Url {
        Url::parse("http://127.0.0.1:9300").unwrap()
    }

    fn credential() -> Credential {
        Credential {
            token: "session-token".to_owned(),
            expires_at_ms: 4_000_000_000_000,
            display_name: "topi".to_owned(),
        }
    }

    fn request() -> reqwest::RequestBuilder {
        client().unwrap().post("http://127.0.0.1:9300/v1/repos")
    }

    #[tokio::test]
    async fn attaches_the_stored_credential_as_a_bearer_token() {
        let request = authorize(request(), &remote(), &Fixed(Some(credential())))
            .await
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            request
                .headers()
                .get(reqwest::header::AUTHORIZATION)
                .unwrap(),
            "Bearer session-token"
        );
    }

    #[tokio::test]
    async fn refuses_a_missing_credential() {
        let err = authorize(request(), &remote(), &Fixed(None))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("not logged in"), "{err}");
        assert!(err.contains("sekai auth login"), "{err}");
    }

    #[tokio::test]
    async fn refuses_an_expired_credential() {
        let expired = Credential {
            expires_at_ms: 0,
            ..credential()
        };
        let err = authorize(request(), &remote(), &Fixed(Some(expired)))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("expired"), "{err}");
        assert!(err.contains("sekai auth login"), "{err}");
    }

    #[test]
    fn canonicalizes_the_stored_base_uri() {
        for (raw, expected) in [
            ("http://localhost:8787", "http://localhost:8787"),
            ("http://localhost:8787/", "http://localhost:8787"),
            ("HTTP://LocalHost:8787/", "http://localhost:8787"),
            ("https://example.com:443/", "https://example.com"),
            ("http://example.com:80", "http://example.com"),
            ("http://host/sekai", "http://host/sekai"),
            ("http://host/sekai///", "http://host/sekai"),
            ("https://host/sekai/?x=1#frag", "https://host/sekai"),
        ] {
            let url = Url::parse(raw).unwrap();
            assert_eq!(base_uri(&url), expected, "{raw}");
        }
    }

    #[test]
    fn joins_endpoints_onto_the_base() {
        for (base, path, expected) in [
            (
                "http://localhost:8787",
                "v1/repos",
                "http://localhost:8787/v1/repos",
            ),
            (
                "http://localhost:8787/",
                "v1/repos",
                "http://localhost:8787/v1/repos",
            ),
            (
                "http://host/sekai",
                "v1/repos",
                "http://host/sekai/v1/repos",
            ),
            (
                "https://host/sekai/",
                "v1/repos",
                "https://host/sekai/v1/repos",
            ),
            (
                "http://host/sekai",
                "api/auth/device/start",
                "http://host/sekai/api/auth/device/start",
            ),
        ] {
            let base = Url::parse(base).unwrap();
            assert_eq!(endpoint(&base, path).unwrap().as_str(), expected);
        }
    }
}
