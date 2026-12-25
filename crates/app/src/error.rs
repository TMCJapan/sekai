//! Composition failures with their source attached.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use core::fmt::Display;

use sekai_storage::{CommitError, ResolveError, StorageError};
use sekai_util::{CommitId, RegionKey, chunk_coord::ChunkCoord};
use sekai_world::{RegionFile, WorldTree};

/// Lift a world-tree or region-handle failure into [`AppError`]. The tree's
/// own error type decides how a region failure surfaces
/// (`From<RegionFile::Error>`); the result is then type-erased, so `app`
/// names no concrete world backend and a host needs no `From` impl.
pub(crate) fn world_error<W: WorldTree>(error: impl Into<W::Error>) -> AppError
where
    W::Error: Send + Sync + 'static,
{
    let error: W::Error = error.into();
    AppError::World(Box::new(error))
}

/// Lift a region-image failure into [`AppError`]: it converts into the
/// handle's error, then the tree's, then is type-erased like [`world_error`].
pub(crate) fn image_error<W: WorldTree>(
    error: impl Into<<W::Region as RegionFile>::Error>,
) -> AppError
where
    W::Error: Send + Sync + 'static,
{
    let error: <W::Region as RegionFile>::Error = error.into();
    world_error::<W>(error)
}

/// Lift a commit-graph failure into [`AppError`]. A backend failure
/// surfaces as [`AppError::Storage`], which keeps its cause: the graph
/// error's message names none.
pub(crate) fn commit_error(error: CommitError<StorageError>) -> AppError {
    match error {
        CommitError::Meta(source) => AppError::Storage(source),
        other @ CommitError::UnknownCommit { .. } => AppError::Commit(other),
    }
}

/// Lift a revision failure into [`AppError`], a backend failure as
/// [`AppError::Storage`] like [`commit_error`]: a store opened from no
/// worktree then fails alike whether HEAD is read directly or through a
/// revision.
pub(crate) fn revision_error(error: ResolveError<StorageError>) -> AppError {
    match error {
        ResolveError::Meta(source) => AppError::Storage(source),
        other @ (ResolveError::UnknownCommit { .. }
        | ResolveError::UnknownCommitPrefix { .. }
        | ResolveError::AmbiguousCommit { .. }
        | ResolveError::UnknownRef { .. }
        | ResolveError::AmbiguousRef { .. }
        | ResolveError::UnbornHead { .. }
        | ResolveError::UnknownRevision { .. }) => AppError::Revision(other),
    }
}

/// Failure for a world tree that reports one region identity twice.
pub(crate) fn duplicate_region(
    key: &RegionKey,
    first: &impl Display,
    second: &impl Display,
) -> AppError {
    AppError::DuplicateRegion {
        key: *key,
        first: first.to_string(),
        second: second.to_string(),
    }
}

/// What a name names, for errors about taken names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameKind {
    /// A branch.
    Branch,
    /// A tag.
    Tag,
    /// A named scope.
    Scope,
    /// A remote.
    Remote,
}

/// What a command looked up and did not find.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup {
    /// A branch to delete.
    Branch,
    /// A tag to delete.
    Tag,
    /// A named scope.
    Scope,
    /// A branch to switch to.
    SwitchTarget,
}

/// What a refused ref operation would have done to the current branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefOperation {
    /// Create the branch, unborn until then.
    Create,
    /// Move the existing branch with `-f`.
    ForceUpdate,
    /// Delete the branch.
    Delete,
}

impl Display for RefOperation {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Create => "create",
            Self::ForceUpdate => "force update",
            Self::Delete => "delete",
        })
    }
}

/// Failures while committing, checking out, or listing commits.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// World filesystem operation failed.
    #[error(transparent)]
    World(#[from] Box<dyn core::error::Error + Send + Sync>),
    /// Storage backend operation failed.
    #[error(transparent)]
    Storage(#[from] sekai_storage::StorageError),
    /// Remote client operation failed.
    #[error(transparent)]
    Remote(#[from] sekai_remote_client::RemoteError),
    /// Remote sync planning or object validation failed.
    #[error("{message}")]
    Fetch {
        /// What failed.
        message: String,
        /// Underlying failure, when there is one.
        #[source]
        source: Option<Box<dyn core::error::Error + Send + Sync>>,
    },
    /// Push planning or object upload failed.
    #[error("{message}")]
    Push {
        /// What failed.
        message: String,
        /// Underlying failure, when there is one.
        #[source]
        source: Option<Box<dyn core::error::Error + Send + Sync>>,
    },
    /// Region image failed to parse or build.
    #[error(transparent)]
    Anvil(#[from] sekai_anvil::AnvilError),
    /// Region file failed to parse, with its location attached for diagnosis.
    #[error("failed to process region file {location}: {source}")]
    RegionFailed {
        /// Where the region file lives.
        location: String,
        /// Underlying parse failure.
        #[source]
        source: sekai_anvil::AnvilError,
    },
    /// Rebuild plan could not be resolved.
    #[error("{0}")]
    Rebuild(crate::rebuild::RebuildError<sekai_storage::StorageError>),
    /// A commit-known region file is missing on disk and the checkout
    /// policy refuses to guess where to rebuild it.
    #[error("region file r.{region_x}.{region_z}.mca of dim {dim_code}, kind {kind_code} is missing and the checkout policy refuses to derive its location", dim_code = key.dim.raw(), kind_code = key.kind.raw(), region_x = key.rx, region_z = key.rz)]
    MissingRegionFile {
        /// Identity of the missing region file.
        key: RegionKey,
    },
    /// Chunk hashing failed.
    #[error(transparent)]
    ChunkHash(#[from] sekai_anvil::ChunkHashError),
    /// Chunk NBT ended before its root compound closed, with its
    /// coordinates attached for diagnosis.
    #[error(
        "chunk {coord} in region r.{rx}.{rz}.mca is truncated: its root compound ends early (the payload is incomplete, not a format mismatch): {source}"
    )]
    TruncatedChunk {
        /// Chunk whose payload is cut short.
        coord: ChunkCoord,
        /// Region X of the owning region file.
        rx: i32,
        /// Region Z of the owning region file.
        rz: i32,
        /// Underlying parse failure that reported the short input.
        #[source]
        source: sekai_anvil::ChunkNbtError,
    },
    /// A payload that could not be reduced to a chunk hash, with its
    /// coordinates attached for diagnosis.
    #[error(
        "chunk {coord} in region r.{rx}.{rz}.mca has no chunk hash (the payload is corrupt, truncated, or of a schema this version does not read): {source}"
    )]
    UnhashableChunk {
        /// Chunk whose payload has no hash.
        coord: ChunkCoord,
        /// Region X of the owning region file.
        rx: i32,
        /// Region Z of the owning region file.
        rz: i32,
        /// Why no key could be derived.
        #[source]
        source: sekai_anvil::ChunkHashError,
    },
    /// Commit-graph operation failed.
    #[error("{0}")]
    Commit(sekai_storage::CommitError<sekai_storage::StorageError>),
    /// A revision could not be resolved to a commit.
    #[error("{0}")]
    Revision(sekai_storage::ResolveError<sekai_storage::StorageError>),
    /// A branch, tag, or scope of that name already exists. Git words
    /// each kind differently (git 2.53).
    #[error("{}", match .kind {
        NameKind::Branch => format!("a branch named '{name}' already exists"),
        NameKind::Tag => format!("tag '{name}' already exists"),
        NameKind::Scope => format!("a scope named '{name}' already exists"),
        NameKind::Remote => format!("a remote named '{name}' already exists"),
    })]
    AlreadyExists {
        /// What the name names.
        kind: NameKind,
        /// The name.
        name: String,
    },
    /// A branch to activate already names a different commit than the
    /// requested one.
    #[error("branch '{name}' already exists at commit {existing}")]
    BranchConflict {
        /// The branch name.
        name: String,
        /// The commit the branch currently names.
        existing: CommitId,
    },
    /// No branch, tag, or scope has that name. Git words the miss per
    /// command (git 2.53).
    #[error("{}", match .kind {
        Lookup::Branch => format!("branch '{name}' not found"),
        Lookup::Tag => format!("tag '{name}' not found"),
        Lookup::Scope => format!("no scope named '{name}'"),
        Lookup::SwitchTarget => format!("invalid reference: {name}"),
    })]
    NotFound {
        /// What the command looked for.
        kind: Lookup,
        /// The name.
        name: String,
    },
    /// The branch is the opened worktree's HEAD, which only a commit
    /// moves (deviation: Git also creates the unborn branch a HEAD
    /// names). Another worktree's HEAD is refused by the store, as
    /// [`StorageError::BranchCheckedOut`](sekai_storage::StorageError::BranchCheckedOut).
    #[error("cannot {op} the current branch '{name}'")]
    CheckedOut {
        /// What was refused.
        op: RefOperation,
        /// The branch.
        name: String,
    },
    /// A rename named no branch while the opened worktree's HEAD is
    /// detached, so there is no current branch to rename.
    #[error("cannot rename the current branch while not on any")]
    NoCurrentBranch,
    /// A non-forced delete refused a branch HEAD's history does not hold
    /// (any branch while HEAD is unborn).
    #[error("the branch '{name}' is not fully merged")]
    NotMerged {
        /// The branch.
        name: String,
    },
    /// A switch rebuilt the world from the branch, then the store refused
    /// to move HEAD onto it: another write moved HEAD, moved or removed
    /// the branch, or checked it out in another worktree in between. The
    /// world holds the branch's commit while HEAD stays where it was, so a
    /// commit now would record that world on HEAD's branch. Rebuild the
    /// world from HEAD with a checkout first, or retry the switch.
    /// Switching back to HEAD's branch does not repair the world: HEAD
    /// already names that branch, so the switch changes nothing.
    #[error("the world was rebuilt from branch '{branch}', but HEAD was not switched to it")]
    SwitchIncomplete {
        /// The branch switched to.
        branch: String,
        /// Why the store refused.
        #[source]
        source: sekai_storage::StorageError,
    },
    /// Scope would select nothing.
    #[error(transparent)]
    InvalidScope(#[from] sekai_util::error::NamedScopeError),
    /// No commit is available for the operation: the store is empty or
    /// HEAD is unborn.
    #[error("no commit selected: the store is empty or HEAD is unborn")]
    NoCommits,
    /// A world tree enumerated one region identity twice.
    #[error("world tree enumerated region {key:?} twice ({first} and {second})")]
    DuplicateRegion {
        /// Identity reported twice.
        key: RegionKey,
        /// Location of the first enumeration.
        first: String,
        /// Location of the second enumeration.
        second: String,
    },
    /// The instance's clock could not produce a Unix-millisecond reading:
    /// no clock is composed, it is before the epoch, or it overflows `u64`.
    #[error("system clock is unavailable or out of range")]
    Clock,
}
