//! The secret-store seam: the OS keyring in production, with the owner-only
//! fallback file when no platform store is available, and the `testing`
//! module's in-memory map when a test installed it.

use std::sync::Arc;

use keyring_core::{CredentialStore, Entry, Error as KeyringError};

use super::file;
use super::{Backend, Credential, Error, Result, SERVICE, StoredCredential};

pub(crate) fn set(key: &str, credential: &Credential) -> Result<Backend> {
    #[cfg(any(test, feature = "testing"))]
    {
        let mut memory = super::testing::lock();
        if let Some(memory) = memory.as_mut() {
            memory.insert(key.to_owned(), serde_json::to_string(credential)?);
            return Ok(Backend::Keyring);
        }
    }

    let json = serde_json::to_string(credential)?;
    match entry(key).and_then(|entry| entry.set_password(&json)) {
        Ok(()) => Ok(Backend::Keyring),
        Err(keyring_error) if unavailable(&keyring_error) => file::set(&file::path()?, key, &json)
            .map(|()| Backend::File)
            .map_err(|file| Error::Fallback {
                keyring: keyring_error,
                file: Box::new(file),
            }),
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn get(key: &str) -> Result<Option<StoredCredential>> {
    #[cfg(any(test, feature = "testing"))]
    {
        let memory = super::testing::lock();
        if let Some(memory) = memory.as_ref() {
            return memory
                .get(key)
                .map(|json| {
                    serde_json::from_str(json).map(|credential| StoredCredential {
                        credential,
                        backend: Backend::Keyring,
                    })
                })
                .transpose()
                .map_err(Into::into);
        }
    }

    let (json, backend) = match entry(key).and_then(|entry| entry.get_password()) {
        Ok(secret) => (Some(secret), Backend::Keyring),
        Err(keyring_error) if unavailable(&keyring_error) => (fallback_get(key)?, Backend::File),
        Err(err) => return Err(err.into()),
    };
    json.map(|json| {
        serde_json::from_str::<Credential>(&json)
            .map(|credential| StoredCredential {
                credential,
                backend,
            })
            .map_err(Into::into)
    })
    .transpose()
}

pub(crate) fn delete(key: &str) -> Result<bool> {
    #[cfg(any(test, feature = "testing"))]
    {
        let mut memory = super::testing::lock();
        if let Some(memory) = memory.as_mut() {
            return Ok(memory.remove(key).is_some());
        }
    }

    let keyring = entry(key).and_then(|entry| entry.delete_credential());
    let file = file::path().map_or(Ok(false), |path| file::delete(&path, key));
    match (keyring, file) {
        (Ok(()), Ok(_)) => Ok(true),
        (Err(KeyringError::NoEntry), Ok(removed)) => Ok(removed),
        (Err(err), Ok(removed)) if unavailable(&err) => Ok(removed),
        (Err(err), Ok(_)) => Err(err.into()),
        (Ok(()), Err(err)) => Err(err),
        (Err(keyring), Err(file)) if unavailable(&keyring) => Err(file),
        (Err(keyring), Err(file)) => Err(Error::Fallback {
            keyring,
            file: Box::new(file),
        }),
    }
}

fn entry(key: &str) -> std::result::Result<Entry, KeyringError> {
    let store = platform_store()?;
    Entry::new_in_store(&store, SERVICE, key)
}

#[cfg(target_os = "macos")]
fn platform_store() -> std::result::Result<Arc<CredentialStore>, KeyringError> {
    apple_native_keyring_store::keychain::Store::new().map(|store| store as Arc<CredentialStore>)
}

#[cfg(target_os = "windows")]
fn platform_store() -> std::result::Result<Arc<CredentialStore>, KeyringError> {
    windows_native_keyring_store::Store::new().map(|store| store as Arc<CredentialStore>)
}

#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "ios", target_os = "android"))
))]
fn platform_store() -> std::result::Result<Arc<CredentialStore>, KeyringError> {
    zbus_secret_service_keyring_store::Store::new().map(|store| store as Arc<CredentialStore>)
}

fn fallback_get(key: &str) -> Result<Option<String>> {
    file::path().map_or_else(|_| Ok(None), |path| file::get(&path, key))
}

/// The keyring is missing rather than broken in a way the user can fix: no
/// platform store exists (headless Linux) or it is unreachable right now.
/// `NoEntry` also falls back so a credential saved before a provider appeared
/// is still found in the file.
const fn unavailable(err: &KeyringError) -> bool {
    matches!(
        err,
        KeyringError::NoEntry
            | KeyringError::PlatformFailure(_)
            | KeyringError::NoStorageAccess(_)
            | KeyringError::NoDefaultStore
    )
}
