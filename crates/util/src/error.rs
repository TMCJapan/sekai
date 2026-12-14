//! Errors shared by the parsing and encoding helpers.

use core::fmt;

use crate::name::NameRule;

impl From<NameRule> for RefNameError {
    fn from(rule: NameRule) -> Self {
        match rule {
            NameRule::Empty => Self::Empty,
            NameRule::TooLong => Self::TooLong(crate::name::MAX_LEN),
            NameRule::BadChar(c) => Self::BadChar(c),
        }
    }
}

impl From<NameRule> for ScopeNameError {
    fn from(rule: NameRule) -> Self {
        match rule {
            NameRule::Empty => Self::Empty,
            NameRule::TooLong => Self::TooLong(crate::name::MAX_LEN),
            NameRule::BadChar(c) => Self::BadChar(c),
        }
    }
}

impl From<NameRule> for RepoNameError {
    fn from(rule: NameRule) -> Self {
        match rule {
            NameRule::Empty => Self::Empty,
            NameRule::TooLong => Self::TooLong(crate::name::MAX_LEN),
            NameRule::BadChar(c) => Self::BadChar(c),
        }
    }
}

impl From<NameRule> for RemoteNameError {
    fn from(rule: NameRule) -> Self {
        match rule {
            NameRule::Empty => Self::Empty,
            NameRule::TooLong => Self::TooLong(crate::name::MAX_LEN),
            NameRule::BadChar(c) => Self::BadChar(c),
        }
    }
}

/// Error returned when parsing an invalid named code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseCodeError;

impl fmt::Display for ParseCodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid identifier or integer code")
    }
}

impl core::error::Error for ParseCodeError {}

/// Hex decoding error for 32-byte hashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HexError {
    /// Hex input had a length other than 64 bytes (32-byte hash).
    BadHexLength(usize),
    /// Hex input contained a byte outside `[0-9a-fA-F]`.
    BadHexChar(u8),
}

impl fmt::Display for HexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadHexLength(len) => write!(f, "invalid hash hex length: {len}, expected 64"),
            Self::BadHexChar(byte) => write!(f, "invalid hex character: {byte:#04X}"),
        }
    }
}

impl core::error::Error for HexError {}

/// Ref name validation failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefNameError {
    /// Name was empty.
    Empty,
    /// Name exceeded the limit; the payload is that limit in bytes
    /// (`RefName::MAX_LEN`).
    TooLong(usize),
    /// Name held a character outside ASCII alphanumerics, `.`, `_`, `-`,
    /// or `/`.
    BadChar(char),
    /// Name has an invalid path shape; the payload is the violated rule
    /// (an empty component, a `..`, or a trailing `.`).
    BadPath(&'static str),
    /// Name started with `-`, which reads as an option on a command line.
    LeadingDash,
    /// Name is reserved; the payload is the reserved spelling
    /// (`RefName::RESERVED`).
    Reserved(&'static str),
    /// Name is spelled like a commit ID (64 hexadecimal digits).
    CommitId,
    /// A full refname lay outside `refs/heads/`, `refs/tags/`, and
    /// `refs/remotes/`.
    UnknownNamespace,
}

impl fmt::Display for RefNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "ref name is empty"),
            Self::TooLong(limit) => write!(f, "ref name exceeds {limit} bytes"),
            Self::BadChar(c) => write!(f, "ref name holds invalid character: {c:?}"),
            Self::BadPath(reason) => {
                write!(f, "ref name has an invalid path shape: {reason}")
            }
            Self::LeadingDash => write!(f, "ref name starts with '-'"),
            Self::Reserved(name) => write!(f, "ref name {name:?} is reserved"),
            Self::CommitId => write!(f, "ref name is spelled like a commit ID"),
            Self::UnknownNamespace => {
                write!(
                    f,
                    "refname is outside refs/heads/, refs/tags/, and refs/remotes/"
                )
            }
        }
    }
}

impl core::error::Error for RefNameError {}

/// A revision outside the adopted grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevisionError {
    /// The revision, or the part before its `~`, is empty.
    Empty,
    /// The starting point is neither `HEAD`, `@`, a commit ID, nor a ref
    /// name.
    Name(RefNameError),
    /// What follows the starting point is not one `~<n>`.
    BadStep,
    /// A range is not two revisions around one `..`.
    BadRange,
}

impl fmt::Display for RevisionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "revision has no starting point"),
            Self::Name(err) => write!(f, "not a commit ID or ref name: {err}"),
            Self::BadStep => write!(f, "expected one ~<n> after the starting point"),
            Self::BadRange => write!(f, "expected one '..' between two revisions"),
        }
    }
}

impl core::error::Error for RevisionError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Name(err) => Some(err),
            _ => None,
        }
    }
}

/// Scope name validation failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeNameError {
    /// Name was empty.
    Empty,
    /// Name exceeded the limit; the payload is that limit in bytes
    /// (`ScopeName::MAX_LEN`).
    TooLong(usize),
    /// Name held a character outside ASCII alphanumerics, `.`, `_`, `-`,
    /// or `/`.
    BadChar(char),
}

impl fmt::Display for ScopeNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "scope name is empty"),
            Self::TooLong(limit) => write!(f, "scope name exceeds {limit} bytes"),
            Self::BadChar(c) => write!(f, "scope name holds invalid character: {c:?}"),
        }
    }
}

impl core::error::Error for ScopeNameError {}

/// Remote name validation failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteNameError {
    /// Name was empty.
    Empty,
    /// Name exceeded the limit; the payload is that limit in bytes
    /// (`RemoteName::MAX_LEN`).
    TooLong(usize),
    /// Name held a character outside ASCII alphanumerics, `.`, `_`, `-`,
    /// or `/`.
    BadChar(char),
    /// Name has an invalid path shape; the payload is the violated rule
    /// (an empty component, a `..`, or a trailing `.`).
    BadPath(&'static str),
    /// Name started with `-`, which reads as an option on a command line.
    LeadingDash,
}

impl fmt::Display for RemoteNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "remote name is empty"),
            Self::TooLong(limit) => write!(f, "remote name exceeds {limit} bytes"),
            Self::BadChar(c) => write!(f, "remote name holds invalid character: {c:?}"),
            Self::BadPath(reason) => {
                write!(f, "remote name has an invalid path shape: {reason}")
            }
            Self::LeadingDash => write!(f, "remote name starts with '-'"),
        }
    }
}

impl core::error::Error for RemoteNameError {}

/// Repository name validation failure: one component of a repository
/// address (an organization or a repository name).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoNameError {
    /// Name was empty.
    Empty,
    /// Name exceeded the limit; the payload is that limit in bytes
    /// (`RepoName::MAX_LEN`).
    TooLong(usize),
    /// Name held a character outside ASCII alphanumerics, `.`, `_`, `-`.
    /// A `/` lands here too: an address component never holds a separator.
    BadChar(char),
    /// Name is `.` or `..`, which traverse a path instead of naming one.
    Traversal,
}

impl fmt::Display for RepoNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "repository name is empty"),
            Self::TooLong(limit) => write!(f, "repository name exceeds {limit} bytes"),
            Self::BadChar(c) => write!(f, "repository name holds invalid character: {c:?}"),
            Self::Traversal => write!(f, "repository name is '.' or '..', which traverse"),
        }
    }
}

impl core::error::Error for RepoNameError {}

/// Repository address validation failure: an `organization/name` pair
/// outside the grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoAddressError {
    /// The address holds no `/` separator; both parts are required.
    MissingSeparator,
    /// The organization part is not a valid name.
    Organization(RepoNameError),
    /// The repository name part is not a valid name.
    Name(RepoNameError),
}

impl fmt::Display for RepoAddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingSeparator => {
                write!(f, "repository address expects organization/name")
            }
            Self::Organization(err) => write!(f, "invalid organization: {err}"),
            Self::Name(err) => write!(f, "invalid repository name: {err}"),
        }
    }
}

impl core::error::Error for RepoAddressError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Organization(err) | Self::Name(err) => Some(err),
            Self::MissingSeparator => None,
        }
    }
}

/// A named scope record that would select nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedScopeError {
    /// The scope names no area.
    NoAreas,
}

impl fmt::Display for NamedScopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAreas => write!(f, "scope selects no area"),
        }
    }
}

impl core::error::Error for NamedScopeError {}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn error_messages() {
        assert_eq!(
            ParseCodeError.to_string(),
            "invalid identifier or integer code"
        );
        assert_eq!(
            HexError::BadHexLength(3).to_string(),
            "invalid hash hex length: 3, expected 64"
        );
        assert_eq!(
            HexError::BadHexChar(b'z').to_string(),
            "invalid hex character: 0x7A"
        );
    }
}
