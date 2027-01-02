//! Shared errors and the store handle.
//!
//! `Store` keeps a backend's metadata and blob adapters together.

use alloc::boxed::Box;
use alloc::string::String;
use core::fmt;

use sekai_util::{ChunkHash, CommitId, Ref, RemoteName};

/// Failures while storing blobs or metadata.
///
/// Paths are plain strings and sources are boxed [`core::error::Error`]s so
/// every backend shares one error surface, whether it runs on a host
/// filesystem or a `no_std` target.
#[derive(Debug)]
pub enum StorageError {
    /// An I/O operation failed at `path`.
    Io {
        /// Location the failing operation targeted.
        path: String,
        /// Underlying I/O failure.
        source: Box<dyn core::error::Error + Send + Sync>,
    },
    /// Requested blob is absent from CAS; this is corruption because tombstones
    /// are represented in metadata.
    BlobMissing {
        /// Hex-encoded hash of the absent blob.
        hex: ChunkHash,
    },
    /// The root holds no initialized store. Only an explicit init creates
    /// one; every other operation must fail here instead of materializing
    /// an empty store as a side effect.
    StoreMissing {
        /// Store root that was expected to hold `version`, `meta.sqlite`,
        /// and the `blobs` keyspace.
        path: String,
    },
    /// Stored hash bytes are not 32 bytes long.
    InvalidHashLength {
        /// Byte length read from storage.
        len: usize,
    },
    /// Stored history integer does not fit its domain type.
    InvalidHistoryValue {
        /// Column that carried the out-of-range value.
        column: &'static str,
        /// Value read from storage.
        value: i64,
    },
    /// A tree node named by its parent is absent from the store.
    MissingTree {
        /// Tree level.
        level: &'static str,
        /// Hash that named the node.
        hash: String,
    },
    /// Stored tree bytes failed their canonical encoding or hash check.
    Tree(crate::TreeError),
    /// Stored ref name fails validation.
    InvalidRefName {
        /// Ref name that failed validation.
        name: String,
    },
    /// Stored scope name fails validation.
    InvalidScopeName {
        /// Scope name that failed validation.
        name: String,
    },
    /// Stored remote name fails validation.
    InvalidRemoteName {
        /// Remote name that failed validation.
        name: String,
    },
    /// Stored repository address fails validation.
    InvalidRepoAddress {
        /// Address that failed validation.
        address: String,
    },
    /// `create_remote` was asked for a name that already exists.
    RemoteExists {
        /// Requested remote name.
        name: RemoteName,
    },
    /// Stored scope has no area: `NamedScope::new` refuses an empty area
    /// set, so `set_scope` never writes one and a scope without area rows
    /// is corruption.
    EmptyScope {
        /// Scope that has no area.
        name: String,
    },
    /// The named ref does not exist.
    ///
    /// Emitted by operations that require the ref to exist
    /// (`move_ref`); lookups and `delete_ref` report
    /// absence as `None`/`false` instead.
    ///
    /// The ref errors carry the whole [`Ref`] and show its full refname: a
    /// branch and a tag may share a short name.
    UnknownRef {
        /// Requested ref.
        name: Ref,
    },
    /// `create_ref` was asked for a name that already exists.
    RefExists {
        /// Requested ref.
        name: Ref,
    },
    /// The branch is a worktree's HEAD, so a ref operation may neither
    /// delete nor move it: only a commit moves the branch HEAD names, so
    /// that the branch always continues the history that worktree records.
    /// A switch refuses another worktree's HEAD branch the same way: a
    /// branch is the HEAD of at most one worktree.
    BranchCheckedOut {
        /// Branch that was asked for.
        name: Ref,
    },
    /// The store was opened from a location no worktree is registered
    /// at, so it has no HEAD: a new commit has nowhere to land.
    UnknownWorktree {
        /// The location the store was opened from.
        location: String,
    },
    /// A new commit does not continue HEAD's commit, which would fork
    /// HEAD onto another history.
    NotContinuing {
        /// Target commit ID the new commit had to include as a parent.
        base: CommitId,
    },
    /// The opened worktree's HEAD is no longer the one a switch started
    /// from: another write moved it in between.
    HeadMoved,
    /// The branch a switch rebuilt the world from no longer names the
    /// commit the switch read: another write moved it in between, and
    /// HEAD on it would sit over a world of another commit.
    BranchMoved {
        /// Branch that was asked for.
        name: Ref,
    },
    /// Stored region-family code does not name a known kind.
    UnknownRegionKind {
        /// Code read from the `kind` column or a dim-tree node entry.
        kind: i32,
    },
    /// Millisecond timestamp does not fit `i64`.
    InvalidTimestamp(u64),
    /// Region file size does not fit `i64`.
    InvalidSize(u64),
    /// The named commit does not exist.
    UnknownCommit {
        /// Requested commit ID.
        id: CommitId,
    },
    /// A received commit's ID does not match the canonical hash of its
    /// contents.
    CommitHashMismatch {
        /// ID claimed by the received commit.
        id: CommitId,
        /// ID derived from the commit's parents, time, and root.
        derived: CommitId,
    },
    /// Database schema version is not supported.
    UnsupportedSchema {
        /// Version found in the store.
        found: i64,
        /// Version this binary supports.
        supported: i64,
    },
    /// A backend-specific operation failed.
    Backend {
        /// Backend name used in diagnostics.
        backend: &'static str,
        /// Underlying backend failure.
        source: Box<dyn core::error::Error + Send + Sync>,
    },
    /// A write batch exceeds the backend's per-invocation statement cap.
    BatchTooLarge {
        /// Number of statements the operation would issue.
        statements: usize,
        /// Backend's statement cap.
        limit: usize,
    },
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "file I/O failed for {path}: {source}"),
            Self::BlobMissing { hex } => write!(f, "blob missing from CAS: {hex}"),
            Self::StoreMissing { path } => {
                write!(f, "no store at {path}: run 'sekai init' to create one")
            }
            Self::InvalidHashLength { len } => {
                write!(
                    f,
                    "stored hash has invalid length: {len} bytes, expected 32"
                )
            }
            Self::InvalidHistoryValue { column, value } => write!(
                f,
                "stored history column {column} has out-of-range value: {value}"
            ),
            Self::MissingTree { level, hash } => {
                write!(f, "stored {level} tree node is missing: {hash}")
            }
            Self::Tree(err) => write!(f, "stored tree node is invalid: {err}"),
            Self::InvalidRefName { name } => write!(f, "stored ref name is invalid: {name}"),
            Self::InvalidScopeName { name } => write!(f, "stored scope name is invalid: {name}"),
            Self::InvalidRemoteName { name } => write!(f, "stored remote name is invalid: {name}"),
            Self::InvalidRepoAddress { address } => {
                write!(f, "stored repository address is invalid: {address}")
            }
            Self::RemoteExists { name } => write!(f, "remote already exists: {name}"),
            Self::EmptyScope { name } => write!(f, "stored scope has no area: {name}"),
            Self::UnknownRef { name } => write!(f, "unknown ref: {name}"),
            Self::RefExists { name } => write!(f, "ref already exists: {name}"),
            Self::BranchCheckedOut { name } => {
                write!(f, "branch is checked out by a worktree: {name}")
            }
            Self::UnknownWorktree { location } => {
                write!(f, "no worktree of this store is registered at {location}")
            }
            Self::NotContinuing { base } => {
                write!(f, "new commit does not continue HEAD's commit {base}")
            }
            Self::HeadMoved => f.write_str("HEAD moved since the switch read it"),
            Self::BranchMoved { name } => {
                write!(f, "branch moved since the switch read it: {name}")
            }
            Self::UnknownRegionKind { kind } => write!(f, "stored region kind is unknown: {kind}"),
            Self::InvalidTimestamp(millis) => write!(f, "timestamp out of range: {millis}"),
            Self::InvalidSize(size) => write!(f, "region size out of range: {size}"),
            Self::UnknownCommit { id } => write!(f, "unknown commit: {id}"),
            Self::CommitHashMismatch { id, derived } => {
                write!(f, "commit {id} does not match its content hash {derived}")
            }
            Self::UnsupportedSchema { found, supported } => write!(
                f,
                "unsupported schema version: {found}, this binary supports {supported} (recreate the store; pre-release stores are not migrated)"
            ),
            Self::Backend { backend, source } => write!(f, "{backend} failed: {source}"),
            Self::BatchTooLarge { statements, limit } => {
                write!(
                    f,
                    "operation requires {statements} statements, exceeding cap {limit}"
                )
            }
        }
    }
}

impl core::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } | Self::Backend { source, .. } => Some(source.as_ref()),
            Self::Tree(source) => Some(source),
            _ => None,
        }
    }
}

impl From<crate::TreeError> for StorageError {
    fn from(source: crate::TreeError) -> Self {
        Self::Tree(source)
    }
}

impl StorageError {
    /// Wrap a backend-specific failure without coupling this crate to that
    /// backend's error type.
    pub fn backend(
        backend: &'static str,
        source: impl core::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::Backend {
            backend,
            source: Box::new(source),
        }
    }
}

/// Metadata and blob adapters owned by one store handle.
#[derive(Debug, Clone)]
pub struct Store<M, C> {
    meta: M,
    blob: C,
}

impl<M, C> Store<M, C> {
    /// Metadata adapter.
    pub(crate) const fn meta(&self) -> &M {
        &self.meta
    }

    /// Mutable metadata adapter.
    pub(crate) const fn meta_mut(&mut self) -> &mut M {
        &mut self.meta
    }

    /// Blob adapter.
    pub(crate) const fn blob(&self) -> &C {
        &self.blob
    }

    /// Mutable blob adapter.
    pub(crate) const fn blob_mut(&mut self) -> &mut C {
        &mut self.blob
    }
}

/// Wrap an I/O failure together with the path that caused it.
///
/// Backend crates build [`StorageError::Io`] through this so the error
/// construction stays in one place. The path is a display string: the
/// boundary never interprets it, only the backend does.
pub fn io_error(
    path: impl Into<String>,
    source: impl core::error::Error + Send + Sync + 'static,
) -> StorageError {
    StorageError::Io {
        path: path.into(),
        source: Box::new(source),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use core::error::Error as _;

    /// Stand-in backend failure: the boundary only needs `Display` plus
    /// `Error`, never a concrete host I/O type.
    #[derive(Debug)]
    struct TestSource(&'static str);

    impl fmt::Display for TestSource {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }

    impl core::error::Error for TestSource {}

    #[test]
    fn io_error_keeps_path_and_source() {
        let err = io_error("store/meta.sqlite", TestSource("disk full"));
        let StorageError::Io { path, source } = &err else {
            panic!("io_error must build the Io variant");
        };

        assert_eq!(path, "store/meta.sqlite");
        assert_eq!(source.to_string(), "disk full");
        assert_eq!(
            err.to_string(),
            "file I/O failed for store/meta.sqlite: disk full"
        );
    }

    #[test]
    fn backend_error_carries_name_and_source() {
        let err = StorageError::backend("sled", TestSource("corrupt tree"));

        assert_eq!(err.to_string(), "sled failed: corrupt tree");
        assert_eq!(
            err.source().map(ToString::to_string).as_deref(),
            Some("corrupt tree")
        );
    }

    #[test]
    fn batch_too_large_reports_counts() {
        let err = StorageError::BatchTooLarge {
            statements: 1200,
            limit: 1000,
        };

        assert_eq!(
            err.to_string(),
            "operation requires 1200 statements, exceeding cap 1000"
        );
    }
}
