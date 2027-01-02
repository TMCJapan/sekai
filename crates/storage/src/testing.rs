//! In-memory [`MetaStore`] fake for unit tests.
//!
//! Compiled only for this crate's own tests and for downstream crates
//! that enable the `testing` feature; a normal build carries no store
//! implementation here.

use alloc::collections::btree_map::Entry;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

use sekai_util::{
    ApplyOutcome, Commit, CommitEntry, CommitId, CommitRef, DimHash, McaHash, NamedScope, Ref,
    RefKind, RefName, RegionHash, Remote, RemoteName, RootHash, ScopeName, chunk_coord::ChunkCoord,
    worktree::Head,
};

use crate::meta::{MetaStore, Repository, commit_hash};
use crate::tree::{DimNode, RegionNode, RootNode, TreeError, TreeNodes};

/// Fake backend failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemError {
    /// A named parent does not exist.
    UnknownParent {
        /// Parent that was asked for.
        id: CommitId,
    },
    /// A received commit's ID does not match its content hash.
    CommitHashMismatch {
        /// ID claimed by the received commit.
        id: CommitId,
        /// ID derived from its contents.
        derived: CommitId,
    },
    /// A ref would name a commit the store does not hold.
    UnknownCommit {
        /// Commit that was asked for.
        id: CommitId,
    },
    /// A tree node named by a parent is absent.
    MissingTree {
        /// Tree level.
        level: &'static str,
    },
    /// Stored tree bytes failed their canonical check.
    CorruptTree(TreeError),
    /// The ref does not exist.
    UnknownRef {
        /// Ref that was asked for.
        name: Ref,
    },
    /// The new commit does not continue HEAD's commit.
    NotContinuing {
        /// Target the new commit had to include as a parent.
        base: CommitId,
    },
    /// The ref already exists.
    RefExists {
        /// Ref that was asked for.
        name: Ref,
    },
    /// The branch is a worktree's HEAD.
    BranchCheckedOut {
        /// Branch that was asked for.
        name: Ref,
    },
    /// The remote name is already registered.
    RemoteExists {
        /// Remote that was asked for.
        name: RemoteName,
    },
    /// The fake was given no HEAD for the worktree it stands for.
    UnknownWorktree,
    /// HEAD is no longer the one a switch started from.
    HeadMoved,
    /// The branch no longer names the commit a switch started from.
    BranchMoved {
        /// Branch that was asked for.
        name: Ref,
    },
}

/// Drive an immediately-ready future without an executor.
///
/// Only valid for futures that never pend (like the fakes below); a
/// pending future would spin here instead of being woken.
pub fn block_on<F: Future>(fut: F) -> F::Output {
    const VTABLE: RawWakerVTable = RawWakerVTable::new(|_| RAW, |_| {}, |_| {}, |_| {});
    const RAW: RawWaker = RawWaker::new(core::ptr::null(), &VTABLE);
    // Safety: the vtable performs no allocation and ignores its pointer,
    // so clone/wake/drop on the shared static are sound no-ops.
    let waker = unsafe { Waker::from_raw(RAW) };
    let mut cx = Context::from_waker(&waker);
    let mut fut = pin!(fut);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(out) => return out,
            Poll::Pending => core::hint::spin_loop(),
        }
    }
}

/// In-memory [`MetaStore`].
#[derive(Debug, Default)]
pub struct MemMeta {
    /// Commits in local record order (oldest first).
    commits: Vec<Commit>,
    /// Root nodes by hash.
    root_nodes: BTreeMap<RootHash, RootNode>,
    /// Dimension nodes by hash.
    dim_nodes: BTreeMap<DimHash, DimNode>,
    /// Region nodes by hash.
    pub(crate) region_nodes: BTreeMap<RegionHash, RegionNode>,
    /// Refs by full refname order.
    pub(crate) refs: BTreeMap<Ref, CommitRef>,
    /// HEAD of the worktree the fake stands for, as if opened from it;
    /// `None` is a location no worktree is registered at.
    pub(crate) head: Option<Head>,
    /// HEADs of the store's other worktrees.
    pub(crate) worktrees: Vec<Head>,
    /// Named scopes by name.
    scopes: BTreeMap<ScopeName, NamedScope>,
    /// Remotes by name.
    remotes: BTreeMap<RemoteName, Remote>,
    /// Cached image content hashes by region node hash.
    mca_hashes: BTreeMap<RegionHash, McaHash>,
    /// Stable local sequence per commit hash.
    seqs: BTreeMap<CommitId, u64>,
    /// Next local sequence number to assign.
    next_seq: u64,
}

impl MemMeta {
    fn seq_of(&self, id: CommitId) -> Option<u64> {
        self.seqs.get(&id).copied()
    }

    fn holds_commit(&self, id: CommitId) -> bool {
        self.commits.iter().any(|held| held.id == id)
    }

    /// Assign a local sequence and append the commit. Returns `false`
    /// when the content-addressed ID already exists.
    fn insert_commit(
        &mut self,
        id: CommitId,
        created_at_ms: u64,
        parents: Vec<CommitId>,
        root: RootHash,
    ) -> bool {
        if self.seqs.contains_key(&id) {
            return false;
        }
        self.next_seq += 1;
        self.seqs.insert(id, self.next_seq);
        self.commits
            .push(Commit::new(id, created_at_ms, parents, root));
        true
    }

    fn insert_nodes(&mut self, nodes: &TreeNodes) -> Result<(), MemError> {
        for (hash, bytes) in &nodes.region {
            let node = RegionNode::decode(bytes, *hash).map_err(MemError::CorruptTree)?;
            self.region_nodes.insert(*hash, node);
        }
        for (hash, bytes) in &nodes.dim {
            let node = DimNode::decode(bytes, *hash).map_err(MemError::CorruptTree)?;
            self.dim_nodes.insert(*hash, node);
        }
        for (hash, bytes) in &nodes.root {
            let node = RootNode::decode(bytes, *hash).map_err(MemError::CorruptTree)?;
            self.root_nodes.insert(*hash, node);
        }
        Ok(())
    }
}

impl MemMeta {
    /// Open the fake from a worktree whose HEAD is `head`. A fresh store
    /// looks like `with_head(Head::Branch(main))`: HEAD unborn on `main`,
    /// with no ref row.
    pub fn with_head(&mut self, head: Head) {
        self.head = Some(head);
    }

    /// Register another worktree, whose HEAD is `head`.
    pub fn with_worktree(&mut self, head: Head) {
        self.worktrees.push(head);
    }

    /// Drop `id`'s record, as a broken history would lack it: a walk that
    /// reads it fails.
    #[cfg(test)]
    pub(crate) fn forget_commit(&mut self, id: CommitId) {
        self.commits.retain(|commit| commit.id != id);
    }

    /// Insert a commit record with an arbitrary ID, for tests that need
    /// particular hash prefixes.
    #[cfg(test)]
    pub(crate) fn insert_commit_with_id(&mut self, id: CommitId) {
        self.insert_commit(id, 0, Vec::new(), RootHash::new([0; 32]));
    }

    /// [`MetaStore::rename_ref`], mirroring the backend's order of checks.
    fn rename(&mut self, old: &Ref, new: &Ref, force: bool) -> Result<Option<CommitId>, MemError> {
        let commit = self.refs.get(old).map(|record| record.commit);
        if commit.is_none() && !self.is_checked_out(old) {
            return Err(MemError::UnknownRef { name: old.clone() });
        }
        if old == new {
            return Ok(commit);
        }
        if self.refs.contains_key(new) && (!force || commit.is_none()) {
            return Err(MemError::RefExists { name: new.clone() });
        }
        if self.is_checked_out(new) {
            return Err(MemError::BranchCheckedOut { name: new.clone() });
        }
        self.refs.remove(new);
        if let Some(commit) = commit {
            self.refs.remove(old);
            self.refs
                .insert(new.clone(), CommitRef::new(new.clone(), commit));
        }
        for head in self.head.iter_mut().chain(&mut self.worktrees) {
            if old.kind == RefKind::Branch
                && matches!(head, Head::Branch(branch) if *branch == old.name)
            {
                *head = Head::Branch(new.name.clone());
            }
        }
        Ok(commit)
    }

    /// [`MetaStore::switch_head`], mirroring the backend's order of checks.
    fn switch(&mut self, from: &Head, branch: &RefName, commit: CommitId) -> Result<(), MemError> {
        let head = self.head.as_ref().ok_or(MemError::UnknownWorktree)?;
        if head != from {
            return Err(MemError::HeadMoved);
        }
        if from.branch() == Some(branch) {
            return Ok(());
        }
        let target = Ref::branch(branch.clone());
        let Some(record) = self.refs.get(&target) else {
            return Err(MemError::UnknownRef { name: target });
        };
        if record.commit != commit {
            return Err(MemError::BranchMoved { name: target });
        }
        // HEAD is `from`, which names another branch, so only another
        // worktree can hold this one.
        if self.is_checked_out(&target) {
            return Err(MemError::BranchCheckedOut { name: target });
        }
        self.head = Some(Head::Branch(branch.clone()));
        Ok(())
    }

    /// Whether `name` is the branch some worktree's HEAD names.
    fn is_checked_out(&self, name: &Ref) -> bool {
        name.kind == RefKind::Branch
            && self
                .head
                .iter()
                .chain(&self.worktrees)
                .any(|head| matches!(head, Head::Branch(branch) if *branch == name.name))
    }
}

impl Repository for MemMeta {
    type Error = MemError;

    fn commit_parents(
        &self,
        commit: CommitId,
    ) -> impl Future<Output = Result<Vec<CommitId>, MemError>> + Send {
        let parents = self
            .commits
            .iter()
            .find(|c| c.id == commit)
            .map_or_default(|c| c.parents.clone());
        core::future::ready(Ok(parents))
    }

    fn lookup_chunk(
        &self,
        commit: CommitId,
        coord: &ChunkCoord,
    ) -> impl Future<Output = Result<Option<CommitEntry>, MemError>> + Send {
        crate::tree::lookup_chunk(self, commit, coord)
    }

    fn visit_commit_chunks<F>(
        &self,
        commit: CommitId,
        visit: F,
    ) -> impl Future<Output = Result<(), MemError>> + Send
    where
        F: FnMut(&CommitEntry) -> bool + Send,
    {
        crate::tree::visit_chunks(self, commit, visit)
    }

    fn receive_objects(
        &mut self,
        commits: &[Commit],
        nodes: &TreeNodes,
    ) -> impl Future<Output = Result<(), MemError>> + Send {
        for (hash, bytes) in &nodes.region {
            if let Err(err) = RegionNode::decode(bytes, *hash) {
                return core::future::ready(Err(MemError::CorruptTree(err)));
            }
        }
        for (hash, bytes) in &nodes.dim {
            if let Err(err) = DimNode::decode(bytes, *hash) {
                return core::future::ready(Err(MemError::CorruptTree(err)));
            }
        }
        for (hash, bytes) in &nodes.root {
            if let Err(err) = RootNode::decode(bytes, *hash) {
                return core::future::ready(Err(MemError::CorruptTree(err)));
            }
        }
        let mut known: BTreeSet<CommitId> = self.commits.iter().map(|c| c.id).collect();
        for commit in commits {
            let derived = commit_hash(&commit.parents, commit.created_at_ms, commit.root);
            if derived != commit.id {
                return core::future::ready(Err(MemError::CommitHashMismatch {
                    id: commit.id,
                    derived,
                }));
            }
            for parent in &commit.parents {
                if !known.contains(parent) {
                    return core::future::ready(Err(MemError::UnknownParent { id: *parent }));
                }
            }
            if !nodes.root.contains_key(&commit.root) && !self.root_nodes.contains_key(&commit.root)
            {
                return core::future::ready(Err(MemError::MissingTree { level: "root" }));
            }
            known.insert(commit.id);
        }
        if let Err(err) = self.insert_nodes(nodes) {
            return core::future::ready(Err(err));
        }
        for commit in commits {
            let mut parents = commit.parents.clone();
            parents.sort();
            parents.dedup();
            self.insert_commit(commit.id, commit.created_at_ms, parents, commit.root);
        }
        core::future::ready(Ok(()))
    }

    fn lookup_commit(
        &self,
        id: CommitId,
    ) -> impl Future<Output = Result<Option<Commit>, MemError>> + Send {
        core::future::ready(Ok(self.commits.iter().find(|c| c.id == id).cloned()))
    }

    fn read_root_node(
        &self,
        hash: RootHash,
    ) -> impl Future<Output = Result<RootNode, MemError>> + Send {
        let node = self
            .root_nodes
            .get(&hash)
            .cloned()
            .ok_or(MemError::MissingTree { level: "root" });
        core::future::ready(node)
    }

    fn read_dim_node(
        &self,
        hash: DimHash,
    ) -> impl Future<Output = Result<DimNode, MemError>> + Send {
        let node = self
            .dim_nodes
            .get(&hash)
            .cloned()
            .ok_or(MemError::MissingTree { level: "dim" });
        core::future::ready(node)
    }

    fn read_region_node(
        &self,
        hash: RegionHash,
    ) -> impl Future<Output = Result<RegionNode, MemError>> + Send {
        let node = self
            .region_nodes
            .get(&hash)
            .cloned()
            .ok_or(MemError::MissingTree { level: "region" });
        core::future::ready(node)
    }

    fn read_dim_nodes(
        &self,
        hashes: &[DimHash],
    ) -> impl Future<Output = Result<Vec<DimNode>, MemError>> + Send {
        let nodes = hashes
            .iter()
            .map(|hash| {
                self.dim_nodes
                    .get(hash)
                    .cloned()
                    .ok_or(MemError::MissingTree { level: "dim" })
            })
            .collect();
        core::future::ready(nodes)
    }

    fn read_region_nodes(
        &self,
        hashes: &[RegionHash],
    ) -> impl Future<Output = Result<Vec<RegionNode>, MemError>> + Send {
        let nodes = hashes
            .iter()
            .map(|hash| {
                self.region_nodes
                    .get(hash)
                    .cloned()
                    .ok_or(MemError::MissingTree { level: "region" })
            })
            .collect();
        core::future::ready(nodes)
    }

    fn lookup_ref(
        &self,
        name: &Ref,
    ) -> impl Future<Output = Result<Option<CommitRef>, MemError>> + Send {
        core::future::ready(Ok(self.refs.get(name).cloned()))
    }

    fn visit_refs<F>(&self, mut visit: F) -> impl Future<Output = Result<(), MemError>> + Send
    where
        F: FnMut(&CommitRef) -> bool + Send,
    {
        for record in self.refs.values() {
            if !visit(record) {
                break;
            }
        }
        core::future::ready(Ok(()))
    }
}

impl MetaStore for MemMeta {
    fn create_commit(
        &mut self,
        created_at_ms: u64,
        parents: &[CommitId],
    ) -> impl Future<Output = Result<CommitId, MemError>> + Send {
        // Mirrors the backend: a parent must exist and a parent listed
        // twice is recorded once, in canonical hash order.
        let mut unique: BTreeSet<CommitId> = BTreeSet::new();
        for parent in parents {
            if !self.commits.iter().any(|commit| commit.id == *parent) {
                return core::future::ready(Err(MemError::UnknownParent { id: *parent }));
            }
            unique.insert(*parent);
        }
        let canonical: Vec<CommitId> = unique.into_iter().collect();
        // No snapshot changes: continue the lowest-hash parent's tree, or
        // start with the canonical empty root.
        let (root, nodes) = canonical
            .first()
            .map_or_else(crate::tree::empty_tree, |parent| {
                self.commits
                    .iter()
                    .find(|commit| commit.id == *parent)
                    .map_or_else(crate::tree::empty_tree, |commit| {
                        (commit.root, TreeNodes::default())
                    })
            });
        let id = commit_hash(&canonical, created_at_ms, root);
        if let Err(err) = self.insert_nodes(&nodes) {
            return core::future::ready(Err(err));
        }
        self.insert_commit(id, created_at_ms, canonical, root);
        core::future::ready(Ok(id))
    }

    fn apply_commit_incremental(
        &mut self,
        created_at_ms: u64,
        parents: &[CommitId],
        entries: &[CommitEntry],
    ) -> impl Future<Output = Result<ApplyOutcome, MemError>> + Send {
        crate::tree::apply_entries(self, created_at_ms, parents, entries)
    }

    fn latest_commit(&self) -> impl Future<Output = Result<Option<Commit>, MemError>> + Send {
        debug_assert!(
            self.commits
                .iter()
                .all(|commit| self.seqs.contains_key(&commit.id)),
            "every recorded commit has a local sequence"
        );
        let latest = self
            .commits
            .iter()
            .max_by_key(|commit| self.seq_of(commit.id))
            .cloned();
        core::future::ready(Ok(latest))
    }

    fn visit_commits<F>(&self, mut visit: F) -> impl Future<Output = Result<(), MemError>> + Send
    where
        F: FnMut(&Commit) -> bool + Send,
    {
        let mut ordered: Vec<&Commit> = self.commits.iter().collect();
        ordered.sort_by_key(|commit| self.seq_of(commit.id));
        for commit in ordered {
            if !visit(commit) {
                break;
            }
        }
        core::future::ready(Ok(()))
    }

    fn commit_tree(
        &mut self,
        created_at_ms: u64,
        parents: &[CommitId],
        root: RootHash,
        nodes: &TreeNodes,
    ) -> impl Future<Output = Result<ApplyOutcome, MemError>> + Send {
        // HEAD decides where the commit lands: bind it before any write,
        // so a fake opened from no worktree changes nothing (the backend
        // does the same in one transaction and rolls back on failure).
        let Some(head) = self.head.clone() else {
            return core::future::ready(Err(MemError::UnknownWorktree));
        };
        let base = match &head {
            Head::Branch(branch) => self
                .refs
                .get(&Ref::branch(branch.clone()))
                .map(|record| record.commit),
            Head::Detached(commit) => Some(*commit),
        };
        // A born HEAD moves along its own history: unrelated parents would
        // fork it away from its commit.
        if let Some(base) = base
            && !parents.contains(&base)
        {
            return core::future::ready(Err(MemError::NotContinuing { base }));
        }
        let mut unique: BTreeSet<CommitId> = BTreeSet::new();
        for parent in parents {
            if !self.commits.iter().any(|commit| commit.id == *parent) {
                return core::future::ready(Err(MemError::UnknownParent { id: *parent }));
            }
            unique.insert(*parent);
        }
        let canonical: Vec<CommitId> = unique.into_iter().collect();
        let id = commit_hash(&canonical, created_at_ms, root);
        if let Err(err) = self.insert_nodes(nodes) {
            return core::future::ready(Err(err));
        }
        self.insert_commit(id, created_at_ms, canonical, root);
        // HEAD moves onto the new commit, in the same step: a HEAD that
        // lags behind its history would fork the next commit.
        match head {
            Head::Branch(branch) => {
                let name = Ref::branch(branch);
                self.refs
                    .entry(name.clone())
                    .and_modify(|record| record.commit = id)
                    .or_insert_with(|| CommitRef::new(name, id));
            }
            Head::Detached(_) => self.head = Some(Head::Detached(id)),
        }
        core::future::ready(Ok(ApplyOutcome { id }))
    }

    fn create_ref(
        &mut self,
        name: &Ref,
        commit: CommitId,
    ) -> impl Future<Output = Result<(), MemError>> + Send {
        // Mirrors the backend: the commit is checked before the name.
        if !self.holds_commit(commit) {
            return core::future::ready(Err(MemError::UnknownCommit { id: commit }));
        }
        if self.refs.contains_key(name) {
            return core::future::ready(Err(MemError::RefExists { name: name.clone() }));
        }
        if self.is_checked_out(name) {
            return core::future::ready(Err(MemError::BranchCheckedOut { name: name.clone() }));
        }
        self.refs
            .insert(name.clone(), CommitRef::new(name.clone(), commit));
        core::future::ready(Ok(()))
    }

    fn move_ref(
        &mut self,
        name: &Ref,
        commit: CommitId,
    ) -> impl Future<Output = Result<(), MemError>> + Send {
        // Mirrors the backend: the commit is checked before the name.
        if !self.holds_commit(commit) {
            return core::future::ready(Err(MemError::UnknownCommit { id: commit }));
        }
        if self.is_checked_out(name) {
            return core::future::ready(Err(MemError::BranchCheckedOut { name: name.clone() }));
        }
        let result = match self.refs.get_mut(name) {
            None => Err(MemError::UnknownRef { name: name.clone() }),
            Some(record) => {
                record.commit = commit;
                Ok(())
            }
        };
        core::future::ready(result)
    }

    fn set_ref(
        &mut self,
        name: &Ref,
        commit: CommitId,
    ) -> impl Future<Output = Result<(), MemError>> + Send {
        if !self.holds_commit(commit) {
            return core::future::ready(Err(MemError::UnknownCommit { id: commit }));
        }
        if self.is_checked_out(name) {
            return core::future::ready(Err(MemError::BranchCheckedOut { name: name.clone() }));
        }
        self.refs
            .insert(name.clone(), CommitRef::new(name.clone(), commit));
        core::future::ready(Ok(()))
    }

    fn rename_ref(
        &mut self,
        old: &Ref,
        new: &Ref,
        force: bool,
    ) -> impl Future<Output = Result<Option<CommitId>, MemError>> + Send {
        core::future::ready(self.rename(old, new, force))
    }

    fn checked_out(&self, name: &Ref) -> impl Future<Output = Result<bool, MemError>> + Send {
        core::future::ready(Ok(self.is_checked_out(name)))
    }

    fn delete_ref(&mut self, name: &Ref) -> impl Future<Output = Result<bool, MemError>> + Send {
        if self.is_checked_out(name) {
            return core::future::ready(Err(MemError::BranchCheckedOut { name: name.clone() }));
        }
        core::future::ready(Ok(self.refs.remove(name).is_some()))
    }

    fn head(&self) -> impl Future<Output = Result<Head, MemError>> + Send {
        core::future::ready(self.head.clone().ok_or(MemError::UnknownWorktree))
    }

    fn switch_head(
        &mut self,
        from: &Head,
        branch: &RefName,
        commit: CommitId,
    ) -> impl Future<Output = Result<(), MemError>> + Send {
        core::future::ready(self.switch(from, branch, commit))
    }

    fn set_scope(
        &mut self,
        scope: &NamedScope,
    ) -> impl Future<Output = Result<(), MemError>> + Send {
        let mut record = scope.clone();
        if let Some(existing) = self.scopes.get(&scope.name) {
            record.created_at_ms = existing.created_at_ms;
        }
        self.scopes.insert(scope.name.clone(), record);
        core::future::ready(Ok(()))
    }

    fn lookup_scope(
        &self,
        name: &ScopeName,
    ) -> impl Future<Output = Result<Option<NamedScope>, MemError>> + Send {
        core::future::ready(Ok(self.scopes.get(name).cloned()))
    }

    fn visit_scopes<F>(&self, mut visit: F) -> impl Future<Output = Result<(), MemError>> + Send
    where
        F: FnMut(&NamedScope) -> bool + Send,
    {
        for scope in self.scopes.values() {
            if !visit(scope) {
                break;
            }
        }
        core::future::ready(Ok(()))
    }

    fn delete_scope(
        &mut self,
        name: &ScopeName,
    ) -> impl Future<Output = Result<bool, MemError>> + Send {
        core::future::ready(Ok(self.scopes.remove(name).is_some()))
    }

    fn create_remote(
        &mut self,
        remote: &Remote,
    ) -> impl Future<Output = Result<(), MemError>> + Send {
        if self.remotes.contains_key(&remote.name) {
            return core::future::ready(Err(MemError::RemoteExists {
                name: remote.name.clone(),
            }));
        }
        self.remotes.insert(remote.name.clone(), remote.clone());
        core::future::ready(Ok(()))
    }

    fn lookup_remote(
        &self,
        name: &RemoteName,
    ) -> impl Future<Output = Result<Option<Remote>, MemError>> + Send {
        core::future::ready(Ok(self.remotes.get(name).cloned()))
    }

    fn visit_remotes<F>(&self, mut visit: F) -> impl Future<Output = Result<(), MemError>> + Send
    where
        F: FnMut(&Remote) -> bool + Send,
    {
        for remote in self.remotes.values() {
            if !visit(remote) {
                break;
            }
        }
        core::future::ready(Ok(()))
    }

    fn put_mca_hash(
        &mut self,
        region: RegionHash,
        mca_hash: McaHash,
    ) -> impl Future<Output = Result<bool, MemError>> + Send {
        let inserted = match self.mca_hashes.entry(region) {
            Entry::Occupied(_) => false,
            Entry::Vacant(entry) => {
                entry.insert(mca_hash);
                true
            }
        };
        core::future::ready(Ok(inserted))
    }

    fn put_mca_hashes(
        &mut self,
        entries: &[(RegionHash, McaHash)],
    ) -> impl Future<Output = Result<usize, MemError>> + Send {
        let mut inserted = 0;
        for &(region, mca_hash) in entries {
            if let Entry::Vacant(entry) = self.mca_hashes.entry(region) {
                entry.insert(mca_hash);
                inserted += 1;
            }
        }
        core::future::ready(Ok(inserted))
    }

    fn mca_hash(
        &self,
        region: RegionHash,
    ) -> impl Future<Output = Result<Option<McaHash>, MemError>> + Send {
        core::future::ready(Ok(self.mca_hashes.get(&region).copied()))
    }

    fn clear_mca_hashes(&mut self) -> impl Future<Output = Result<u64, MemError>> + Send {
        let removed = u64::try_from(self.mca_hashes.len()).unwrap_or(u64::MAX);
        self.mca_hashes.clear();
        core::future::ready(Ok(removed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use sekai_util::{ChunkHash, Dimension, RefName, RegionKind};

    const OVER: Dimension = Dimension::OVERWORLD;
    const REGION: RegionKind = RegionKind::Region;

    const fn coord(x: i32, z: i32) -> ChunkCoord {
        ChunkCoord::new(OVER, REGION, x, z)
    }

    fn present(x: i32, z: i32, byte: u8) -> CommitEntry {
        CommitEntry::new(coord(x, z), Some(ChunkHash::new([byte; 32])))
    }

    /// A fresh store: HEAD unborn on `main`, with no ref row.
    fn store_with_ref() -> MemMeta {
        let mut meta = MemMeta::default();
        meta.with_head(Head::Branch(RefName::parse("main").unwrap()));
        meta
    }

    #[test]
    fn a_commit_must_continue_heads_commit() {
        let mut meta = store_with_ref();
        let first = block_on(meta.apply_commit_incremental(1_000, &[], &[present(0, 0, 1)]))
            .unwrap()
            .id;

        // An empty parent list on a born HEAD would move HEAD into an
        // unrelated history.
        let err =
            block_on(meta.apply_commit_incremental(2_000, &[], &[present(1, 0, 2)])).unwrap_err();
        assert_eq!(err, MemError::NotContinuing { base: first });

        // The rejected call wrote nothing.
        let second = block_on(meta.apply_commit_incremental(3_000, &[first], &[present(1, 0, 2)]))
            .unwrap()
            .id;
        assert_ne!(second, first);
        assert_eq!(
            block_on(meta.lookup_ref(&Ref::branch(RefName::parse("main").unwrap())))
                .unwrap()
                .unwrap()
                .commit,
            second
        );
    }

    #[test]
    fn mem_meta_satisfies_lookup_contract() {
        let mut meta = store_with_ref();
        let id = block_on(meta.apply_commit_incremental(5, &[], &[present(0, 0, 3)]))
            .unwrap()
            .id;
        let row = block_on(meta.lookup_chunk(id, &coord(0, 0)))
            .unwrap()
            .unwrap();
        assert_eq!(row, present(0, 0, 3));
        assert!(
            block_on(meta.lookup_commit(CommitId([0xFF; 32])))
                .unwrap()
                .is_none()
        );
    }

    fn branch(raw: &str) -> Ref {
        Ref::branch(RefName::parse(raw).unwrap())
    }

    #[test]
    fn create_ref_refuses_a_taken_name_or_a_missing_commit() {
        let mut meta = store_with_ref();
        let root = block_on(meta.create_commit(1_000, &[])).unwrap();
        let missing = CommitId([0xEE; 32]);

        assert_eq!(
            block_on(meta.create_ref(&branch("dev"), missing)),
            Err(MemError::UnknownCommit { id: missing })
        );
        block_on(meta.create_ref(&branch("dev"), root)).unwrap();
        let created = block_on(meta.lookup_ref(&branch("dev"))).unwrap().unwrap();
        assert_eq!(created, CommitRef::new(branch("dev"), root));
        assert_eq!(
            block_on(meta.create_ref(&branch("dev"), root)),
            Err(MemError::RefExists {
                name: branch("dev")
            })
        );
        // HEAD's unborn branch has no ref, but its name is held.
        assert_eq!(
            block_on(meta.create_ref(&branch("main"), root)),
            Err(MemError::BranchCheckedOut {
                name: branch("main")
            })
        );
    }

    #[test]
    fn checked_out_reports_every_worktrees_head() {
        let mut meta = store_with_ref();
        let dev = branch("dev");
        let other = branch("other");

        assert_eq!(block_on(meta.checked_out(&branch("main"))), Ok(true));
        assert_eq!(block_on(meta.checked_out(&dev)), Ok(false));
        meta.with_worktree(Head::Branch(RefName::parse("other").unwrap()));
        assert_eq!(block_on(meta.checked_out(&other)), Ok(true));
    }

    #[test]
    fn rename_ref_carries_heads_and_guards_the_new_name() {
        let mut meta = store_with_ref();
        let root = block_on(meta.create_commit(1_000, &[])).unwrap();
        for name in ["dev", "taken"] {
            block_on(meta.create_ref(&branch(name), root)).unwrap();
        }
        meta.with_worktree(Head::Branch(RefName::parse("dev").unwrap()));
        meta.with_worktree(Head::Branch(RefName::parse("held").unwrap()));

        assert_eq!(
            block_on(meta.rename_ref(&branch("gone"), &branch("x"), true)),
            Err(MemError::UnknownRef {
                name: branch("gone")
            })
        );
        assert_eq!(
            block_on(meta.rename_ref(&branch("dev"), &branch("dev"), false)),
            Ok(Some(root))
        );
        assert_eq!(
            block_on(meta.rename_ref(&branch("dev"), &branch("taken"), false)),
            Err(MemError::RefExists {
                name: branch("taken")
            })
        );
        // A HEAD's branch, born or unborn, is never the new name.
        for held in ["main", "held"] {
            assert_eq!(
                block_on(meta.rename_ref(&branch("taken"), &branch(held), true)),
                Err(MemError::BranchCheckedOut { name: branch(held) })
            );
        }

        // `force` overwrites; the worktree on `dev` follows the rename.
        assert_eq!(
            block_on(meta.rename_ref(&branch("dev"), &branch("taken"), true)),
            Ok(Some(root))
        );
        assert_eq!(block_on(meta.lookup_ref(&branch("dev"))), Ok(None));
        assert_eq!(
            block_on(meta.lookup_ref(&branch("taken"))),
            Ok(Some(CommitRef::new(branch("taken"), root)))
        );
        assert_eq!(
            meta.worktrees[0],
            Head::Branch(RefName::parse("taken").unwrap())
        );

        // An unborn branch has no ref to replace `taken` with, so even
        // `force` leaves it.
        assert_eq!(
            block_on(meta.rename_ref(&branch("main"), &branch("taken"), true)),
            Err(MemError::RefExists {
                name: branch("taken")
            })
        );
        assert_eq!(
            block_on(meta.lookup_ref(&branch("taken"))),
            Ok(Some(CommitRef::new(branch("taken"), root)))
        );

        // HEAD's unborn branch renames HEAD only.
        assert_eq!(
            block_on(meta.rename_ref(&branch("main"), &branch("trunk"), false)),
            Ok(None)
        );
        assert_eq!(
            block_on(meta.head()),
            Ok(Head::Branch(RefName::parse("trunk").unwrap()))
        );
        assert_eq!(block_on(meta.lookup_ref(&branch("trunk"))), Ok(None));
    }

    #[test]
    fn move_ref_moves_only_an_existing_branch_no_head_names() {
        let mut meta = store_with_ref();
        let first = block_on(meta.create_commit(1_000, &[])).unwrap();
        let second = block_on(meta.create_commit(2_000, &[first])).unwrap();
        block_on(meta.create_ref(&branch("dev"), first)).unwrap();

        block_on(meta.move_ref(&branch("dev"), second)).unwrap();
        assert_eq!(
            block_on(meta.lookup_ref(&branch("dev"))).unwrap().unwrap(),
            CommitRef::new(branch("dev"), second)
        );
        assert_eq!(
            block_on(meta.move_ref(&branch("gone"), first)),
            Err(MemError::UnknownRef {
                name: branch("gone")
            })
        );
        // HEAD's branch, unborn here, and another worktree's are refused
        // before the lookup.
        meta.with_worktree(Head::Branch(RefName::parse("dev").unwrap()));
        for name in ["main", "dev"] {
            assert_eq!(
                block_on(meta.move_ref(&branch(name), first)),
                Err(MemError::BranchCheckedOut { name: branch(name) })
            );
            assert_eq!(
                block_on(meta.delete_ref(&branch(name))),
                Err(MemError::BranchCheckedOut { name: branch(name) })
            );
        }
        assert_eq!(block_on(meta.lookup_ref(&branch("main"))).unwrap(), None);
    }

    #[test]
    fn switch_head_moves_only_an_unchanged_head_onto_a_free_branch() {
        let mut meta = store_with_ref();
        let root = block_on(meta.apply_commit_incremental(1_000, &[], &[]))
            .unwrap()
            .id;
        let next = block_on(meta.apply_commit_incremental(2_000, &[root], &[]))
            .unwrap()
            .id;
        for name in ["dev", "held"] {
            block_on(meta.create_ref(&branch(name), root)).unwrap();
        }
        meta.with_worktree(Head::Branch(RefName::parse("held").unwrap()));
        let on = |raw| Head::Branch(RefName::parse(raw).unwrap());
        let dev = RefName::parse("dev").unwrap();

        // Refusals in the backend's order, each leaving HEAD on `main`.
        let refusals = [
            (on("dev"), "dev", root, MemError::HeadMoved),
            (
                on("main"),
                "gone",
                root,
                MemError::UnknownRef {
                    name: branch("gone"),
                },
            ),
            (
                on("main"),
                "dev",
                next,
                MemError::BranchMoved {
                    name: branch("dev"),
                },
            ),
            (
                on("main"),
                "held",
                root,
                MemError::BranchCheckedOut {
                    name: branch("held"),
                },
            ),
        ];
        for (from, to, commit, expected) in refusals {
            let to = RefName::parse(to).unwrap();
            assert_eq!(
                block_on(meta.switch_head(&from, &to, commit)),
                Err(expected)
            );
            assert_eq!(block_on(meta.head()), Ok(on("main")));
        }

        block_on(meta.switch_head(&on("main"), &dev, root)).unwrap();
        assert_eq!(block_on(meta.head()), Ok(on("dev")));
        // Switching to the branch HEAD names changes nothing, whatever
        // the commit.
        block_on(meta.switch_head(&on("dev"), &dev, next)).unwrap();
        assert_eq!(block_on(meta.head()), Ok(on("dev")));

        // An unborn HEAD switches too, and no ref of it is left behind;
        // switching to its own unborn branch changes nothing.
        meta.with_head(on("fresh"));
        block_on(meta.switch_head(&on("fresh"), &RefName::parse("fresh").unwrap(), root)).unwrap();
        assert_eq!(block_on(meta.head()), Ok(on("fresh")));
        block_on(meta.switch_head(&on("fresh"), &dev, root)).unwrap();
        assert_eq!(block_on(meta.head()), Ok(on("dev")));
        assert_eq!(block_on(meta.lookup_ref(&branch("fresh"))), Ok(None));

        // A detached HEAD switches too.
        meta.with_head(Head::Detached(next));
        block_on(meta.switch_head(&Head::Detached(next), &dev, root)).unwrap();
        assert_eq!(block_on(meta.head()), Ok(on("dev")));

        let mut nowhere = MemMeta::default();
        assert_eq!(
            block_on(nowhere.switch_head(&on("main"), &dev, root)),
            Err(MemError::UnknownWorktree)
        );
    }

    #[test]
    fn receive_objects_validates_and_is_idempotent() {
        let mut meta = store_with_ref();
        let (root, nodes) = crate::tree::empty_tree();
        let parent_id = commit_hash(&[], 1_000, root);
        let parent = Commit::new(parent_id, 1_000, Vec::new(), root);
        let child_id = commit_hash(&[parent_id], 2_000, root);
        let child = Commit::new(child_id, 2_000, vec![parent_id], root);

        let bad = Commit::new(CommitId([0xEE; 32]), 1_000, Vec::new(), root);
        assert!(matches!(
            block_on(meta.receive_objects(&[bad], &nodes)),
            Err(MemError::CommitHashMismatch { .. })
        ));

        let missing_root = RootHash::new([0xAB; 32]);
        let missing_id = commit_hash(&[], 1_000, missing_root);
        let missing = Commit::new(missing_id, 1_000, Vec::new(), missing_root);
        assert!(matches!(
            block_on(meta.receive_objects(&[missing], &TreeNodes::default())),
            Err(MemError::MissingTree { .. })
        ));

        assert!(matches!(
            block_on(meta.receive_objects(core::slice::from_ref(&child), &nodes)),
            Err(MemError::UnknownParent { id }) if id == parent_id
        ));
        assert!(block_on(meta.receive_objects(&[child.clone(), parent.clone()], &nodes)).is_err());
        assert!(block_on(meta.lookup_commit(child_id)).unwrap().is_none());
        assert!(block_on(meta.lookup_commit(parent_id)).unwrap().is_none());

        block_on(meta.receive_objects(&[parent.clone(), child.clone()], &nodes)).unwrap();
        block_on(meta.receive_objects(&[parent.clone(), child.clone()], &nodes)).unwrap();
        assert_eq!(
            block_on(meta.lookup_commit(parent_id)).unwrap(),
            Some(parent)
        );
        assert_eq!(block_on(meta.lookup_commit(child_id)).unwrap(), Some(child));
        assert!(block_on(meta.read_root_node(root)).is_ok());
    }

    #[test]
    fn set_ref_creates_or_moves_without_disturbing_heads() {
        let mut meta = store_with_ref();
        let first = block_on(meta.create_commit(1_000, &[])).unwrap();
        let second = block_on(meta.create_commit(2_000, &[first])).unwrap();
        let dev = branch("dev");
        block_on(meta.set_ref(&dev, first)).unwrap();
        block_on(meta.set_ref(&dev, second)).unwrap();
        assert_eq!(
            block_on(meta.lookup_ref(&dev)).unwrap().unwrap().commit,
            second
        );
        let missing = CommitId([0xEE; 32]);
        assert_eq!(
            block_on(meta.set_ref(&dev, missing)),
            Err(MemError::UnknownCommit { id: missing })
        );
        assert_eq!(
            block_on(meta.set_ref(&branch("main"), first)),
            Err(MemError::BranchCheckedOut {
                name: branch("main")
            })
        );
        assert_eq!(
            block_on(meta.lookup_ref(&dev)).unwrap().unwrap().commit,
            second
        );
    }

    #[test]
    fn a_commit_lands_on_the_opened_worktrees_head() {
        // A fake opened from no worktree writes nothing.
        let mut meta = MemMeta::default();
        assert_eq!(
            block_on(meta.apply_commit_incremental(1_000, &[], &[present(0, 0, 1)])),
            Err(MemError::UnknownWorktree)
        );
        assert_eq!(meta.commits, []);

        // The first commit on an unborn HEAD creates its branch; another
        // worktree's branch stays where it was.
        let mut meta = store_with_ref();
        let first = block_on(meta.apply_commit_incremental(1_000, &[], &[present(0, 0, 1)]))
            .unwrap()
            .id;
        block_on(meta.create_ref(&branch("other"), first)).unwrap();
        meta.with_worktree(Head::Branch(RefName::parse("other").unwrap()));
        let second = block_on(meta.apply_commit_incremental(2_000, &[first], &[present(1, 0, 2)]))
            .unwrap()
            .id;
        let target = |meta: &MemMeta, name| {
            block_on(meta.lookup_ref(&branch(name)))
                .unwrap()
                .map(|record| record.commit)
        };
        assert_eq!(
            (target(&meta, "main"), target(&meta, "other")),
            (Some(second), Some(first))
        );

        // A detached HEAD moves itself and no branch.
        meta.with_head(Head::Detached(first));
        let third = block_on(meta.apply_commit_incremental(3_000, &[first], &[present(2, 0, 3)]))
            .unwrap()
            .id;
        assert_eq!(meta.head, Some(Head::Detached(third)));
        assert_eq!(
            (target(&meta, "main"), target(&meta, "other")),
            (Some(second), Some(first))
        );
    }
}
