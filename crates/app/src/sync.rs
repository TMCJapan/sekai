//! Store-side support for remote sync: detached object receive and ref
//! access used by fetch.
//!
//! Wire decoding and HTTP live outside the library; these methods keep the
//! store mutations on the app boundary and preserve the crash order (blobs
//! are put and synced before [`SekaiInstance::receive_objects`] records
//! metadata).

use alloc::vec::Vec;

use sekai_platform::{thread::ThreadRunner, time::Clock};
use sekai_storage::{
    BlobStore as _, DimNode, MetaStore as _, RegionNode, Repository as _, RootNode, TreeNodes,
};
use sekai_util::{
    ChunkHash, Commit, CommitId, CommitRef, DimHash, Ref, RefKind, RegionHash, RootHash,
};

use crate::error::{AppError, commit_error};
use crate::instance::SekaiInstance;

impl<S: crate::SekaiStore, T: ThreadRunner, B: Clock> SekaiInstance<S, T, B> {
    /// Store received chunk payloads in CAS in one batch, returning how many
    /// were newly inserted.
    pub async fn put_blobs(&mut self, blobs: Vec<(ChunkHash, Vec<u8>)>) -> Result<usize, AppError> {
        self.store
            .blob_mut()
            .put_batch(blobs)
            .await
            .map_err(AppError::Storage)
    }

    /// Make received blobs durable before metadata names them.
    pub async fn sync_blobs(&mut self) -> Result<(), AppError> {
        self.store
            .blob_mut()
            .sync()
            .await
            .map_err(AppError::Storage)
    }

    /// Whether each chunk payload in `hashes` is already present in CAS,
    /// in input order.
    pub async fn blobs_exist(&self, hashes: &[ChunkHash]) -> Result<Vec<bool>, AppError> {
        self.store
            .blob()
            .contains_batch(hashes)
            .await
            .map_err(AppError::Storage)
    }

    /// Record received snapshot trees and commits without moving refs or
    /// HEAD.
    pub async fn receive_objects(
        &mut self,
        commits: &[Commit],
        nodes: &TreeNodes,
    ) -> Result<(), AppError> {
        self.store
            .meta_mut()
            .receive_objects(commits, nodes)
            .await
            .map_err(AppError::Storage)
    }

    /// Look up one commit record.
    pub async fn lookup_commit(&self, id: CommitId) -> Result<Option<Commit>, AppError> {
        self.store
            .meta()
            .lookup_commit(id)
            .await
            .map_err(AppError::Storage)
    }

    /// Look up one ref.
    pub async fn lookup_ref(&self, name: &Ref) -> Result<Option<CommitRef>, AppError> {
        self.store
            .meta()
            .lookup_ref(name)
            .await
            .map_err(AppError::Storage)
    }

    /// Every remote-tracking ref in full refname order.
    pub async fn list_remote_refs(&self) -> Result<Vec<CommitRef>, AppError> {
        sekai_storage::refs::list_refs_of(self.store.meta(), RefKind::Remote)
            .await
            .map_err(commit_error)
    }

    /// Create `name` at `commit`, or move it when it already exists, in one
    /// store operation.
    pub async fn update_ref(
        &mut self,
        name: &Ref,
        commit: CommitId,
    ) -> Result<CommitRef, AppError> {
        self.store
            .meta_mut()
            .set_ref(name, commit)
            .await
            .map_err(AppError::Storage)?;
        Ok(CommitRef::new(name.clone(), commit))
    }

    /// Remove `name`, returning whether it existed.
    pub async fn delete_ref(&mut self, name: &Ref) -> Result<bool, AppError> {
        self.store
            .meta_mut()
            .delete_ref(name)
            .await
            .map_err(AppError::Storage)
    }

    /// Read and verify one root snapshot-tree node.
    pub async fn read_root_node(&self, hash: RootHash) -> Result<RootNode, AppError> {
        self.store
            .meta()
            .read_root_node(hash)
            .await
            .map_err(AppError::Storage)
    }

    /// Read and verify several dimension snapshot-tree nodes in one backend
    /// read.
    pub async fn read_dim_nodes(&self, hashes: &[DimHash]) -> Result<Vec<DimNode>, AppError> {
        self.store
            .meta()
            .read_dim_nodes(hashes)
            .await
            .map_err(AppError::Storage)
    }

    /// Read and verify several region snapshot-tree nodes in one backend
    /// read.
    pub async fn read_region_nodes(
        &self,
        hashes: &[RegionHash],
    ) -> Result<Vec<RegionNode>, AppError> {
        self.store
            .meta()
            .read_region_nodes(hashes)
            .await
            .map_err(AppError::Storage)
    }
}
