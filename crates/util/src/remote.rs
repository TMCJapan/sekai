//! Remote configuration: named repositories a store syncs with (ADR-0051).
//!
//! A remote is local configuration, not history: it names one hosted
//! repository and the server base URI that serves it. Nothing here contacts
//! the server; sync commands resolve the record and build their requests
//! from it.

use alloc::string::String;
use core::{fmt, str::FromStr};

use crate::error::RemoteNameError;
use crate::name;
use crate::repo::RepoAddress;

/// Validated local remote name, such as `origin`.
///
/// Names are 1-255 bytes of ASCII alphanumerics plus `.`, `_`, `-`, and
/// `/`, with no empty `/`-separated component, no `..`, no trailing `.`,
/// and no leading `-`. The shape keeps a name usable as the prefix of a
/// remote-tracking ref (`refs/remotes/<name>/...`).
///
/// Ordering and uniqueness are byte-wise and case-sensitive, so `origin`
/// and `Origin` are distinct remotes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RemoteName(String);

impl RemoteName {
    /// Longest accepted name, in bytes (names are ASCII-only).
    #[allow(dead_code)]
    const MAX_LEN: usize = name::MAX_LEN;

    /// Validate `raw` into a remote name.
    pub fn parse(raw: &str) -> Result<Self, RemoteNameError> {
        name::check(raw).map_err(RemoteNameError::from)?;
        if raw.split('/').any(str::is_empty) {
            return Err(RemoteNameError::BadPath("empty path component"));
        }
        if raw.contains("..") {
            return Err(RemoteNameError::BadPath("contains '..'"));
        }
        if raw.ends_with('.') {
            return Err(RemoteNameError::BadPath("ends with '.'"));
        }
        if raw.starts_with('-') {
            return Err(RemoteNameError::LeadingDash);
        }
        Ok(Self(String::from(raw)))
    }

    /// Borrow the validated name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RemoteName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for RemoteName {
    type Err = RemoteNameError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

/// A named repository on a remote server.
///
/// `base_uri` is the server base the caller validated (the CLI accepts only
/// `http` and `https`); the store treats it as an opaque string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    /// Local name the store keys the remote by.
    pub name: RemoteName,
    /// Repository address on the remote.
    pub repo: RepoAddress,
    /// Server base URI, without a trailing slash.
    pub base_uri: String,
}

impl Remote {
    /// Construct a remote record.
    pub const fn new(name: RemoteName, repo: RepoAddress, base_uri: String) -> Self {
        Self {
            name,
            repo,
            base_uri,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::RepoAddressError;
    use alloc::string::ToString;

    #[test]
    fn accepts_remote_names() {
        for raw in ["origin", "upstream", "hub/main", "x-y.z_w", "1/2"] {
            assert_eq!(RemoteName::parse(raw).unwrap().as_str(), raw);
        }
        assert_eq!(
            RemoteName::from_str("origin").unwrap().to_string(),
            "origin"
        );
    }

    #[test]
    fn rejects_names_outside_the_grammar() {
        assert_eq!(RemoteName::parse(""), Err(RemoteNameError::Empty));
        assert_eq!(
            RemoteName::parse(&"a".repeat(RemoteName::MAX_LEN + 1)),
            Err(RemoteNameError::TooLong(RemoteName::MAX_LEN))
        );
        assert_eq!(RemoteName::parse("a b"), Err(RemoteNameError::BadChar(' ')));
        for raw in ["/origin", "origin/", "a//b"] {
            assert_eq!(
                RemoteName::parse(raw),
                Err(RemoteNameError::BadPath("empty path component")),
                "{raw}"
            );
        }
        for raw in ["..", "a..b", "a/../b"] {
            assert_eq!(
                RemoteName::parse(raw),
                Err(RemoteNameError::BadPath("contains '..'")),
                "{raw}"
            );
        }
        assert_eq!(
            RemoteName::parse("origin."),
            Err(RemoteNameError::BadPath("ends with '.'"))
        );
        assert_eq!(
            RemoteName::parse("-origin"),
            Err(RemoteNameError::LeadingDash)
        );
        assert_eq!(RemoteNameError::Empty.to_string(), "remote name is empty");
    }

    #[test]
    fn records_keep_their_repository_and_base_uri() {
        let name = RemoteName::parse("origin").unwrap();
        let repo = RepoAddress::parse("foo/bar").unwrap();
        let remote = Remote::new(
            name.clone(),
            repo.clone(),
            String::from("https://example.com"),
        );
        assert_eq!(remote.name, name);
        assert_eq!(remote.repo, repo);
        assert_eq!(remote.base_uri, "https://example.com");
        assert_eq!(
            RepoAddress::parse("foo"),
            Err(RepoAddressError::MissingSeparator)
        );
    }
}
