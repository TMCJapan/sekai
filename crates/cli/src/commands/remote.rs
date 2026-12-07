//! Shared HTTP plumbing for commands that talk to a sekai remote.

use anyhow::Context as _;
use reqwest::Url;

/// HTTP client for the remote API. reqwest's `rustls-no-provider`
/// feature leaves the crypto provider to the binary (ADR-0042): install
/// ring's once per process; a repeated install is a no-op.
pub(crate) fn client() -> anyhow::Result<reqwest::Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .context("failed to build the HTTP client")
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
