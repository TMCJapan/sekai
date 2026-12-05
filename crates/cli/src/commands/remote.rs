//! Shared HTTP client and error decoding for the remote API.
//!
//! Repository and authentication commands speak to the same server, so the
//! client setup, endpoint joining, and `{"code", "message"}` error decoding
//! live here (ADR-0041, ADR-0042).

use std::path::Path;

use anyhow::Context as _;
use reqwest::Url;
use sekai_app::SekaiStoreOpener as _;
use sekai_storage_local::LocalStore;
use serde::Deserialize;
use serde::de::DeserializeOwned;

/// The credential key for a remote: its base URL without a trailing slash.
pub(crate) fn remote_key(remote: &Url) -> String {
    remote.as_str().trim_end_matches('/').to_owned()
}

/// Whether `store` names an initialized store or a store link file.
pub(crate) fn store_present(store: &str) -> bool {
    sekai_storage_local::local_store_exists(store) || Path::new(store).is_file()
}

/// The bearer token stored in `store` for `remote`, if the store exists and
/// has one. A missing or non-store path stays unauthenticated, so explicit
/// `repo organization/name` commands still run outside a store (ADR-0042).
pub(crate) async fn stored_token(store: &str, remote: &Url) -> anyhow::Result<Option<String>> {
    if !store_present(store) {
        return Ok(None);
    }
    let opened = LocalStore::open(store)
        .await
        .with_context(|| format!("open of {store} failed"))?;
    let config = opened
        .read_config()
        .with_context(|| format!("config read for {store} failed"))?;
    Ok(config
        .credentials()
        .token(&remote_key(remote))
        .map(str::to_owned))
}

/// HTTP client for the remote API. reqwest's `rustls-no-provider` feature
/// leaves the crypto provider to the binary (ADR-0042): install ring's
/// once per process; a repeated install is a no-op.
pub(crate) fn client() -> anyhow::Result<reqwest::Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .context("failed to build the HTTP client")
}

/// A path under the remote's base URL. A trailing slash keeps `join` from
/// dropping the base's last path segment, so a reverse-proxied base like
/// `http://host/sekai` works too.
pub(crate) fn endpoint(base: &Url, path: &str) -> anyhow::Result<Url> {
    let mut base = base.clone();
    if !base.path().ends_with('/') {
        base.set_path(&format!("{}/", base.path()));
    }
    base.join(path).context("invalid remote URL")
}

/// Decode a successful response body, or turn the remote's error body into
/// the command's context chain.
pub(crate) async fn response_json<T: DeserializeOwned>(
    response: reqwest::Response,
    operation: &str,
) -> anyhow::Result<T> {
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        let message = match serde_json::from_str::<RemoteError>(&body) {
            Ok(err) => format!("{} ({})", err.message, err.code),
            Err(_) if body.trim().is_empty() => "no error body".to_owned(),
            Err(_) => body,
        };
        anyhow::bail!("{operation} failed (HTTP {status}): {message}");
    }
    response
        .json()
        .await
        .with_context(|| format!("{operation} got an unreadable response"))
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
    fn joins_a_path_onto_the_base() {
        for (base, path, expected) in [
            (
                "http://localhost:8787",
                "v1/repos",
                "http://localhost:8787/v1/repos",
            ),
            (
                "http://localhost:8787/",
                "v1/auth/me",
                "http://localhost:8787/v1/auth/me",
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
        ] {
            let base = Url::parse(base).unwrap();
            assert_eq!(endpoint(&base, path).unwrap().as_str(), expected);
        }
    }

    #[test]
    fn reads_the_remote_error_body() {
        let err: RemoteError =
            serde_json::from_str(r#"{"code":"invalid_name","message":"bad name"}"#).unwrap();
        assert_eq!(err.code, "invalid_name");
        assert_eq!(err.message, "bad name");
    }
}
