//! Credential storage for sekai remotes.
//!
//! One credential per remote base URL, preferably kept in the platform's
//! secure store (macOS Keychain, Windows Credential Manager, the Secret
//! Service on Linux) through `keyring`. When no platform store is available
//! (headless Linux without a Secret Service, for example), `save` falls back
//! to an owner-only JSON file under the user's config directory. The remote
//! URL is canonicalized into the entry name, so every spelling of one base
//! names one credential.
//!
//! The API is synchronous. On Linux the Secret Service backend runs over
//! zbus with its tokio feature: call these functions from a blocking thread
//! (`tokio::task::spawn_blocking`), never from a runtime worker thread, or
//! the bus round trip can deadlock (keyring-rs issue #132).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use url::Url;

mod file;
mod store;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

/// The keyring service name every sekai credential is stored under.
const SERVICE: &str = "sekai";

/// A remote session credential, as the device-flow token endpoint reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credential {
    /// Opaque session token; the remote stores only its SHA-256 hash.
    pub token: String,
    /// Session expiry as Unix milliseconds.
    pub expires_at_ms: i64,
    /// Account display name, for sign-in reporting.
    pub display_name: String,
}

/// The backend that accepted a credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// The platform's secure credential store.
    Keyring,
    /// The owner-only fallback file (see [`fallback_path`]).
    File,
}

/// A loaded credential plus the backend that served it, so `auth status`
/// can report where the secret lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCredential {
    /// The session credential.
    pub credential: Credential,
    /// The backend that served it.
    pub backend: Backend,
}

/// Keyring, file, and decoding failures. Callers add the remote and
/// operation context (the CLI wraps them in `anyhow`).
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("OS keyring operation failed")]
    Keyring(#[from] keyring::Error),
    #[error("fallback credential file operation failed")]
    File(#[from] std::io::Error),
    #[error("stored credential is not valid JSON")]
    Decode(#[from] serde_json::Error),
    #[error("no configuration directory is available for the fallback credential file")]
    NoConfigDir,
    #[error("OS keyring operation failed ({keyring}) and the fallback credential file failed")]
    Fallback {
        keyring: keyring::Error,
        #[source]
        file: Box<Self>,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

/// Store (or replace) the credential for `remote`, reporting whether the
/// keyring or the fallback file accepted it.
pub fn save(remote: &Url, credential: &Credential) -> Result<Backend> {
    store::set(&remote_key(remote), credential)
}

/// Read the credential for `remote`; `None` when nothing is stored. The
/// keyring wins when both it and the fallback file have an entry.
pub fn load(remote: &Url) -> Result<Option<Credential>> {
    Ok(load_with_backend(remote)?.map(|stored| stored.credential))
}

/// Read the credential for `remote` together with the backend that served
/// it; `None` when nothing is stored.
pub fn load_with_backend(remote: &Url) -> Result<Option<StoredCredential>> {
    store::get(&remote_key(remote))
}

/// Remove the credential for `remote` from both backends; `false` when
/// neither had one.
pub fn delete(remote: &Url) -> Result<bool> {
    store::delete(&remote_key(remote))
}

/// The path of the owner-only fallback file used when the OS keyring is
/// unavailable. The file is created on the first fallback save.
pub fn fallback_path() -> Result<PathBuf> {
    file::path()
}

/// The canonical keyring user name for a remote base URL.
///
/// It is the normalized origin plus the path without trailing slashes.
/// Query and fragment never identify a remote, and `http://h:80/`,
/// `HTTP://h`, and `http://h/` must all name one entry.
pub fn remote_key(remote: &Url) -> String {
    let mut key = remote.origin().ascii_serialization();
    key.push_str(remote.path().trim_end_matches('/'));
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credential() -> Credential {
        Credential {
            token: "opaque-token".to_owned(),
            expires_at_ms: 1_700_000_000_000,
            display_name: "topi".to_owned(),
        }
    }

    fn parse(url: &str) -> Url {
        Url::parse(url).unwrap()
    }

    #[test]
    fn canonicalizes_every_spelling_of_one_base() {
        for (url, expected) in [
            ("http://localhost:8787", "http://localhost:8787"),
            ("http://localhost:8787/", "http://localhost:8787"),
            ("HTTP://LocalHost:8787/", "http://localhost:8787"),
            ("https://example.com:443/", "https://example.com"),
            ("http://example.com:80", "http://example.com"),
            ("http://host/sekai", "http://host/sekai"),
            ("http://host/sekai///", "http://host/sekai"),
            ("https://host/sekai/?x=1#frag", "https://host/sekai"),
        ] {
            assert_eq!(remote_key(&parse(url)), expected, "{url}");
        }
        // Different bases stay different entries.
        assert_ne!(
            remote_key(&parse("http://host/sekai")),
            remote_key(&parse("http://host/other"))
        );
        assert_ne!(
            remote_key(&parse("http://host:8787")),
            remote_key(&parse("http://host:8788"))
        );
    }

    #[test]
    fn credential_json_round_trips() {
        let json = serde_json::to_string(&credential()).unwrap();
        assert_eq!(
            json,
            r#"{"token":"opaque-token","expires_at_ms":1700000000000,"display_name":"topi"}"#
        );
        assert_eq!(
            serde_json::from_str::<Credential>(&json).unwrap(),
            credential()
        );
    }

    #[test]
    fn save_load_delete_round_trip() {
        testing::use_memory_store();
        let remote = parse("http://127.0.0.1:9001");
        assert_eq!(load(&remote).unwrap(), None);
        assert!(!delete(&remote).unwrap());

        save(&remote, &credential()).unwrap();
        assert_eq!(load(&remote).unwrap(), Some(credential()));

        // A second save replaces the credential under the same key, and a
        // different spelling of the base reads the same entry.
        let updated = Credential {
            token: "rotated".to_owned(),
            ..credential()
        };
        save(&parse("http://127.0.0.1:9001/"), &updated).unwrap();
        assert_eq!(load(&remote).unwrap(), Some(updated));

        assert!(delete(&remote).unwrap());
        assert!(!delete(&remote).unwrap());
        assert_eq!(load(&remote).unwrap(), None);
    }

    #[test]
    fn remotes_never_share_an_entry() {
        testing::use_memory_store();
        let first = parse("http://127.0.0.1:9002");
        let second = parse("http://127.0.0.1:9003");
        save(&first, &credential()).unwrap();
        assert_eq!(load(&second).unwrap(), None);
        assert!(delete(&first).unwrap());
    }

    #[test]
    fn load_reports_the_serving_backend() {
        testing::use_memory_store();
        let remote = parse("http://127.0.0.1:9005");
        assert_eq!(load_with_backend(&remote).unwrap(), None);

        save(&remote, &credential()).unwrap();
        let stored = load_with_backend(&remote).unwrap().unwrap();
        assert_eq!(stored.credential, credential());
        assert_eq!(stored.backend, Backend::Keyring);
    }

    #[test]
    fn a_corrupt_stored_credential_fails_loudly() {
        testing::use_memory_store();
        let remote = parse("http://127.0.0.1:9004");
        testing::lock()
            .as_mut()
            .unwrap()
            .insert(remote_key(&remote), "not json".to_owned());
        assert!(matches!(load(&remote), Err(Error::Decode(_))));
    }
}
