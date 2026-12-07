//! Owner-only fallback store for systems without an OS keyring.
//!
//! The file is one JSON object keyed by the canonical remote name; each value
//! is the same credential JSON the keyring backend stores. Writes go through a
//! temporary sibling plus `rename`, and the file is owner-only on Unix.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{Error, Result};

pub(crate) fn path() -> Result<PathBuf> {
    config_dir()
        .map(|dir| dir.join("sekai").join("credentials.json"))
        .ok_or(Error::NoConfigDir)
}

pub(crate) fn set(path: impl AsRef<Path>, key: &str, credential_json: &str) -> Result<()> {
    let path = path.as_ref();
    let mut credentials = read(path)?;
    credentials.insert(key.to_owned(), serde_json::from_str(credential_json)?);
    write(path, &credentials)
}

pub(crate) fn get(path: impl AsRef<Path>, key: &str) -> Result<Option<String>> {
    read(path)?
        .get(key)
        .map(serde_json::to_string)
        .transpose()
        .map_err(Into::into)
}

pub(crate) fn delete(path: impl AsRef<Path>, key: &str) -> Result<bool> {
    let path = path.as_ref();
    let mut credentials = read(path)?;
    let removed = credentials.remove(key).is_some();
    if removed {
        write(path, &credentials)?;
    }
    Ok(removed)
}

fn read(path: impl AsRef<Path>) -> Result<BTreeMap<String, Value>> {
    match std::fs::read(path) {
        Ok(bytes) if bytes.is_empty() => Ok(BTreeMap::new()),
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(err) => Err(err.into()),
    }
}

fn write(path: impl AsRef<Path>, credentials: &BTreeMap<String, Value>) -> Result<()> {
    let path = path.as_ref();
    let parent = path.parent().ok_or(Error::NoConfigDir)?;
    std::fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
    }

    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o600))?;
    }
    temp.as_file_mut()
        .write_all(&serde_json::to_vec_pretty(credentials)?)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

fn config_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
            })
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join(".config"))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credential(token: &str) -> String {
        format!(r#"{{"token":"{token}","expires_at_ms":1700000000000,"display_name":"topi"}}"#)
    }

    fn json(credential: &str) -> Value {
        serde_json::from_str(credential).unwrap()
    }

    fn stored(path: impl AsRef<Path>, key: &str) -> Option<Value> {
        get(path, key)
            .unwrap()
            .map(|json| serde_json::from_str(&json).unwrap())
    }

    #[test]
    fn round_trips_and_removes_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sekai").join("credentials.json");

        assert_eq!(stored(&path, "https://one.example"), None);
        assert!(!delete(&path, "https://one.example").unwrap());

        set(&path, "https://one.example", &credential("one")).unwrap();
        set(&path, "https://two.example", &credential("two")).unwrap();
        assert_eq!(
            stored(&path, "https://one.example"),
            Some(json(&credential("one")))
        );
        assert_eq!(
            stored(&path, "https://two.example"),
            Some(json(&credential("two")))
        );

        set(&path, "https://one.example", &credential("rotated")).unwrap();
        assert_eq!(
            stored(&path, "https://one.example"),
            Some(json(&credential("rotated")))
        );
        assert_eq!(
            stored(&path, "https://two.example"),
            Some(json(&credential("two")))
        );

        assert!(delete(&path, "https://one.example").unwrap());
        assert_eq!(stored(&path, "https://one.example"), None);
        assert_eq!(
            stored(&path, "https://two.example"),
            Some(json(&credential("two")))
        );
    }

    #[test]
    fn an_empty_file_is_an_empty_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        std::fs::write(&path, b"").unwrap();
        assert_eq!(get(&path, "https://one.example").unwrap(), None);
    }

    #[test]
    fn a_corrupt_file_fails_loudly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        std::fs::write(&path, b"not json").unwrap();
        assert!(matches!(
            get(&path, "https://one.example"),
            Err(Error::Decode(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn writes_owner_only_files() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sekai").join("credentials.json");
        set(&path, "https://one.example", &credential("one")).unwrap();

        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
