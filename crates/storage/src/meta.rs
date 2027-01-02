//! Commit metadata and snapshot-tree storage.
//!
//! Commits form a history graph: every commit names the commits it
//! continues (`parents`) and one content-addressed root snapshot tree.
//! Backends store each tree level as opaque canonical bytes; the codec lives
//! in [`crate::tree`]. Reads follow root -> dim -> region -> CAS leaf.

use alloc::vec::Vec;
use core::future::Future;
use sekai_util::{
    ApplyOutcome, Commit, CommitEntry, CommitId, CommitRef, DimHash, McaHash, NamedScope, Ref,
    RefName, RegionHash, Remote, RemoteName, RootHash, ScopeName, chunk_coord::ChunkCoord,
    hash_bytes, worktree::Head,
};

use crate::{DimNode, RegionNode, RootNode, TreeNodes};

/// Repository object graph and ref reads shared by every backend.
///
/// This is the backend-neutral port a hosted repository (D1, HTTP, ...) can
/// implement without adopting local-only features such as worktree HEADs,
/// scopes, remotes, and the derived region-image cache. [`MetaStore`] extends
/// it with those local write and state operations.
pub trait Repository {
    /// Backend failure (query errors, constraint violations, ...).
    type Error;

    /// Direct parents of `commit` in ascending ID order; empty for the
    /// root of a history.
    ///
    /// An unknown commit yields an empty list: the trait reports what is
    /// stored, not what exists. The use cases above it check for existence
    /// first.
    fn commit_parents(
        &self,
        commit: CommitId,
    ) -> impl Future<Output = Result<Vec<CommitId>, Self::Error>> + Send;

    /// Effective present entry for (`commit`, `coord`), or `None` when the
    /// snapshot has no chunk there. Absence is the tombstone.
    fn lookup_chunk(
        &self,
        commit: CommitId,
        coord: &ChunkCoord,
    ) -> impl Future<Output = Result<Option<CommitEntry>, Self::Error>> + Send;

    /// Commit metadata for `id`, or `None` when it does not exist. Its
    /// parents come in ascending ID order, as from [`Self::commit_parents`].
    fn lookup_commit(
        &self,
        id: CommitId,
    ) -> impl Future<Output = Result<Option<Commit>, Self::Error>> + Send;

    /// Visit every present chunk of one commit's snapshot, in global
    /// coordinate order. Absent coordinates are never visited. Return
    /// `false` to stop early.
    ///
    /// The snapshot is materialized before the visitor runs, so the early
    /// return saves iteration, not the read: the walk costs the whole tree
    /// no matter where the visitor stops.
    fn visit_commit_chunks<F>(
        &self,
        commit: CommitId,
        visit: F,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send
    where
        F: FnMut(&CommitEntry) -> bool + Send;

    /// Read and verify one root node. A missing or corrupt node is a
    /// backend error, never an empty tree.
    fn read_root_node(
        &self,
        hash: RootHash,
    ) -> impl Future<Output = Result<RootNode, Self::Error>> + Send;

    /// Read and verify one dimension node.
    fn read_dim_node(
        &self,
        hash: DimHash,
    ) -> impl Future<Output = Result<DimNode, Self::Error>> + Send;

    /// Read and verify one region node.
    fn read_region_node(
        &self,
        hash: RegionHash,
    ) -> impl Future<Output = Result<RegionNode, Self::Error>> + Send;

    /// Read and verify several dimension nodes in one backend read.
    ///
    /// Returns one node per input hash, in input order; a repeated hash
    /// yields a repeated node. A missing or corrupt node is a backend
    /// error, never an empty tree. An empty input reads nothing.
    fn read_dim_nodes(
        &self,
        hashes: &[DimHash],
    ) -> impl Future<Output = Result<Vec<DimNode>, Self::Error>> + Send;

    /// Read and verify several region nodes in one backend read.
    ///
    /// Returns one node per input hash, in input order; a repeated hash
    /// yields a repeated node. A missing or corrupt node is a backend
    /// error, never an empty tree. An empty input reads nothing.
    fn read_region_nodes(
        &self,
        hashes: &[RegionHash],
    ) -> impl Future<Output = Result<Vec<RegionNode>, Self::Error>> + Send;

    /// Record received snapshot trees and commits without moving any ref
    /// or HEAD.
    ///
    /// This is the detached receive port used by sync: objects arrive from
    /// another repository and must land without disturbing the local
    /// worktree. `commits` must list every parent before its children, and
    /// each parent must already exist in the store or appear earlier in the
    /// slice. Every commit ID must equal the canonical [`commit_hash`] of
    /// its contents. Nodes are verified and inserted before the commits in
    /// one transaction; already stored objects are left untouched, so
    /// re-receiving an object stream is idempotent.
    fn receive_objects(
        &mut self,
        commits: &[Commit],
        nodes: &TreeNodes,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// The ref `name`, or `None` when it does not exist.
    fn lookup_ref(
        &self,
        name: &Ref,
    ) -> impl Future<Output = Result<Option<CommitRef>, Self::Error>> + Send;

    /// Visit refs in full refname order (byte-wise).
    fn visit_refs<F>(&self, visit: F) -> impl Future<Output = Result<(), Self::Error>> + Send
    where
        F: FnMut(&CommitRef) -> bool + Send;
}

/// Local repository metadata: commits, refs, worktrees, scopes, remotes, and
/// the derived region-image cache.
///
/// Extends the shared [`Repository`] graph and ref reads with the writes and
/// local-only state concrete local backends own.
pub trait MetaStore: Repository {
    /// Append a commit continuing `parents` with no snapshot changes; an empty
    /// parent list starts a history with the empty tree.
    ///
    /// The ID is derived from the commit's canonical content, so recording
    /// the same logical commit twice returns the existing ID instead of
    /// adding a row. Every parent must exist and a parent listed twice is
    /// recorded once.
    fn create_commit(
        &mut self,
        created_at_ms: u64,
        parents: &[CommitId],
    ) -> impl Future<Output = Result<CommitId, Self::Error>> + Send;

    /// Most recently recorded commit in the store, or `None` when no
    /// commit has been recorded yet.
    fn latest_commit(&self) -> impl Future<Output = Result<Option<Commit>, Self::Error>> + Send;

    /// Visit commits in local record order (oldest first). Return `false`
    /// to stop early.
    fn visit_commits<F>(&self, visit: F) -> impl Future<Output = Result<(), Self::Error>> + Send
    where
        F: FnMut(&Commit) -> bool + Send;

    /// Record a commit whose root tree and newly written nodes are already
    /// built.
    ///
    /// Nodes are inserted children-first, child before parent, in the same
    /// transaction as the commit row. Unchanged subtrees are shared by hash
    /// and not re-inserted. The new commit continues `parents`; an empty
    /// list starts a history. Recording a commit whose hash already exists
    /// is idempotent: the existing ID is returned, while HEAD still moves
    /// onto that commit.
    ///
    /// The commit lands on [`Self::head`]. It must continue HEAD's commit:
    /// when HEAD is born, `parents` includes that commit, and backends
    /// reject a mismatch instead of silently forking HEAD onto another
    /// history. HEAD moves onto the new commit in the same transaction: a
    /// branch HEAD names moves (an unborn one is created), and a detached
    /// HEAD moves itself. A store opened from no worktree has no HEAD and
    /// writes nothing.
    ///
    /// Referenced blobs must already be flushed to CAS.
    fn commit_tree(
        &mut self,
        created_at_ms: u64,
        parents: &[CommitId],
        root: RootHash,
        nodes: &TreeNodes,
    ) -> impl Future<Output = Result<ApplyOutcome, Self::Error>> + Send;

    /// Apply fresh entries to the parent snapshot, insert the resulting
    /// nodes, and record the commit atomically.
    fn apply_commit_incremental(
        &mut self,
        created_at_ms: u64,
        parents: &[CommitId],
        entries: &[CommitEntry],
    ) -> impl Future<Output = Result<ApplyOutcome, Self::Error>> + Send;

    /// Create the ref `name` pointing at `commit`.
    ///
    /// Fails when `commit` does not exist, then when `name` already
    /// exists, then when `name` is a branch any worktree's HEAD names:
    /// creating the unborn branch a HEAD names would move that HEAD, and
    /// only a commit or a switch moves HEAD.
    fn create_ref(
        &mut self,
        name: &Ref,
        commit: CommitId,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Point the existing ref `name` at `commit`.
    ///
    /// Fails when `name` or `commit` does not exist, and when `name` is any
    /// worktree's HEAD, unborn too: only a commit ([`Self::commit_tree`]
    /// or [`Self::apply_commit_incremental`]) moves the branch HEAD names,
    /// so that it always continues the history its worktree records.
    fn move_ref(
        &mut self,
        name: &Ref,
        commit: CommitId,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Create `name` at `commit`, or move it there when it already exists,
    /// in one atomic step.
    ///
    /// Fails when `commit` does not exist, and when `name` is any
    /// worktree's HEAD, unborn too, like [`Self::create_ref`] and
    /// [`Self::move_ref`] (listed in [`Self::checked_out`]).
    fn set_ref(
        &mut self,
        name: &Ref,
        commit: CommitId,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Rename `old` to `new`, moving every worktree HEAD that names `old`
    /// along in the same step. Returns the commit `old` named, `None` when
    /// it is unborn: a HEAD names it with no ref behind it, and only the
    /// HEADs are renamed.
    ///
    /// Renaming onto itself changes nothing. Fails when `old` neither
    /// exists nor is named by a HEAD, then when `new` exists, unless
    /// `force` overwrites it with a born `old` (an unborn `old` would
    /// move its HEADs onto `new`'s commit with no checkout), then when
    /// `new` is a branch any worktree's HEAD names, born or unborn:
    /// overwriting or creating it would move that HEAD.
    fn rename_ref(
        &mut self,
        old: &Ref,
        new: &Ref,
        force: bool,
    ) -> impl Future<Output = Result<Option<CommitId>, Self::Error>> + Send;

    /// Whether some worktree's HEAD names `name`, born or unborn, the
    /// opened worktree included. The ref writes ([`Self::create_ref`],
    /// [`Self::move_ref`], [`Self::set_ref`], [`Self::delete_ref`], and
    /// [`Self::rename_ref`] for its new name) refuse such a branch.
    fn checked_out(&self, name: &Ref) -> impl Future<Output = Result<bool, Self::Error>> + Send;

    /// Remove `name`. Returns whether a ref was removed.
    ///
    /// A branch that is any worktree's HEAD is never removed, unborn too;
    /// the refusal comes before the lookup, as Git's does.
    fn delete_ref(&mut self, name: &Ref) -> impl Future<Output = Result<bool, Self::Error>> + Send;

    /// The HEAD of the worktree this store was opened from: where new
    /// commits land.
    ///
    /// The backend owns how an opened store finds its worktree; this layer
    /// sees no locations. Fails when the store was opened from a location
    /// no worktree is registered at.
    fn head(&self) -> impl Future<Output = Result<Head, Self::Error>> + Send;

    /// Point the HEAD of the worktree this store was opened from at the
    /// existing branch `branch`, provided that HEAD is still `from` and
    /// `branch` still names `commit`.
    ///
    /// A compare-and-set: the caller rebuilds the world from `commit`, the
    /// branch's commit it read when it started, before calling, and `from`
    /// is the HEAD it read then. Fails when the store was opened from no
    /// worktree, then when HEAD is no longer `from`. A `from` that already
    /// names `branch` then changes nothing, born or unborn, and `commit`
    /// is not compared: no HEAD moves. Otherwise it fails when `branch`
    /// does not exist, then when it names another commit than `commit`,
    /// then when another worktree's HEAD names it; nothing changes on a
    /// failure. An unborn branch HEAD leaves has no ref, so nothing of it
    /// remains, as in Git.
    fn switch_head(
        &mut self,
        from: &Head,
        branch: &RefName,
        commit: CommitId,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Store `scope`, replacing every area of an existing scope of the same
    /// name in one atomic step.
    fn set_scope(
        &mut self,
        scope: &NamedScope,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// The scope with this name, or `None` when it does not exist.
    fn lookup_scope(
        &self,
        name: &ScopeName,
    ) -> impl Future<Output = Result<Option<NamedScope>, Self::Error>> + Send;

    /// Visit scopes in name order.
    fn visit_scopes<F>(&self, visit: F) -> impl Future<Output = Result<(), Self::Error>> + Send
    where
        F: FnMut(&NamedScope) -> bool + Send;

    /// Remove `name` with all its areas. Returns whether a scope was removed.
    fn delete_scope(
        &mut self,
        name: &ScopeName,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send;

    /// Register `remote` under its name.
    ///
    /// A remote is local configuration: it names one repository on one
    /// server base URI and is never part of history or sync. Fails when the
    /// name is already taken.
    fn create_remote(
        &mut self,
        remote: &Remote,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// The remote `name`, or `None` when it does not exist.
    fn lookup_remote(
        &self,
        name: &RemoteName,
    ) -> impl Future<Output = Result<Option<Remote>, Self::Error>> + Send;

    /// Visit remotes in name order (byte-wise).
    fn visit_remotes<F>(&self, visit: F) -> impl Future<Output = Result<(), Self::Error>> + Send
    where
        F: FnMut(&Remote) -> bool + Send;

    /// Store the image content hash under the region node hash. Returns
    /// `true` when newly inserted.
    ///
    /// `mca_hash` must be the `hash_bytes` digest of the image that produced
    /// `region`; the backend stores it as given and never re-hashes.
    ///
    /// Storing an existing region hash is an idempotent `false`: the first
    /// entry wins. Different raw files can normalize to the same region node,
    /// so any image hash that produced the node is a valid representative.
    fn put_mca_hash(
        &mut self,
        region: RegionHash,
        mca_hash: McaHash,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send;

    /// Store many image content hashes in one backend call, returning how
    /// many were newly inserted.
    ///
    /// The same first-entry-wins rule as [`Self::put_mca_hash`] applies per
    /// region hash, including a region repeated inside the batch. Backends
    /// that pay a fixed cost per statement (a durable commit, a round trip)
    /// commit the batch in one transaction, so one update pass pays one
    /// durable write instead of one per file.
    fn put_mca_hashes(
        &mut self,
        entries: &[(RegionHash, McaHash)],
    ) -> impl Future<Output = Result<usize, Self::Error>> + Send;

    /// The cached image's content hash.
    ///
    /// `None` when the region has no entry: a cold cache is normal, never
    /// an error. This is the cheap side of the file-level change check.
    fn mca_hash(
        &self,
        region: RegionHash,
    ) -> impl Future<Output = Result<Option<McaHash>, Self::Error>> + Send;

    /// Remove every cached entry, returning how many were removed.
    ///
    /// Always safe: the cache is derived state, so wiping it costs
    /// performance only and never changes what a commit or checkout reads
    /// or writes. Entries written concurrently with the clear may survive;
    /// they are equally derived and harmless.
    fn clear_mca_hashes(&mut self) -> impl Future<Output = Result<u64, Self::Error>> + Send;
}

/// Compute the content-addressed ID for one commit.
///
/// A commit is identified by a Blake3 hash over its logical contents: its
/// parents, creation time, and root snapshot tree. Parents are sorted and
/// deduplicated before hashing, so duplicate or reordered input cannot change
/// the ID. Two histories with the same parents, time, and tree therefore
/// produce the same commit ID, just as Git hashes the same tree, parents, and
/// metadata to the same commit. The derivation is part of the storage
/// contract: `commit_tree` idempotency depends on every backend computing
/// the same ID for the same logical commit.
///
/// `parents` is sorted and deduplicated canonically, so the result does not
/// depend on input order or duplicate values. It is empty for the root of a
/// history.
pub fn commit_hash(parents: &[CommitId], created_at_ms: u64, root: RootHash) -> CommitId {
    const DOMAIN: &[u8] = b"sekai-commit-v2\0";

    let mut sorted_parents: Vec<CommitId> = parents.to_vec();
    sorted_parents.sort();
    sorted_parents.dedup();

    let mut input = Vec::with_capacity(DOMAIN.len() + 8 + sorted_parents.len() * 32 + 8 + 32);
    input.extend_from_slice(DOMAIN);
    input.extend_from_slice(&count_bytes(sorted_parents.len()));
    for parent in &sorted_parents {
        input.extend_from_slice(&parent.0);
    }
    input.extend_from_slice(&created_at_ms.to_be_bytes());
    input.extend_from_slice(root.as_bytes());

    CommitId(hash_bytes(&input))
}

fn count_bytes(count: usize) -> [u8; 8] {
    debug_assert!(
        u64::try_from(count).is_ok(),
        "commit list length fits in u64"
    );
    u64::try_from(count).unwrap_or(u64::MAX).to_be_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(byte: u8) -> RootHash {
        RootHash::new([byte; 32])
    }

    #[test]
    fn identical_inputs_produce_identical_ids() {
        let a = commit_hash(&[], 1_000, root(1));
        let b = commit_hash(&[], 1_000, root(1));
        assert_eq!(a, b);
    }

    #[test]
    fn input_order_and_duplicates_do_not_matter() {
        let parent_a = CommitId([1; 32]);
        let parent_b = CommitId([2; 32]);
        let ab = commit_hash(&[parent_a, parent_b], 1_000, root(3));
        let reversed = commit_hash(&[parent_b, parent_a], 1_000, root(3));
        assert_eq!(ab, reversed);
        let repeated = commit_hash(&[parent_a, parent_b, parent_a], 1_000, root(3));
        assert_eq!(ab, repeated);
    }

    #[test]
    fn parent_time_and_root_change_the_id() {
        let base = commit_hash(&[], 1_000, root(1));
        assert_ne!(base, commit_hash(&[CommitId([9; 32])], 1_000, root(1)));
        assert_ne!(base, commit_hash(&[], 1_001, root(1)));
        assert_ne!(base, commit_hash(&[], 1_000, root(2)));
    }
}
