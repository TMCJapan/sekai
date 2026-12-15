//! Store-side support for remote sync: detached object receive and ref
//! access used by fetch.
//!
//! Wire decoding and HTTP live outside the library; these methods keep the
//! store mutations on the app boundary and preserve the crash order (blobs
//! are put and synced before [`SekaiInstance::receive_objects`] records
//! metadata).

use alloc::vec::Vec;

use sekai_platform::{thread::ThreadRunner, time::Clock};
use sekai_storage::{BlobStore as _, DimNode, MetaStore as _, RegionNode, RootNode, TreeNodes};
use sekai_util::{
    ChunkHash, Commit, CommitEntry, CommitId, CommitRef, DimHash, Ref, RefKind, RegionHash,
    RootHash,
};

use crate::error::{AppError, commit_error};
use crate::instance::SekaiInstance;

impl<S: crate::SekaiStore, T: ThreadRunner, B: Clock> SekaiInstance<S, T, B> {
    /// Store a received chunk payload in CAS, returning whether it was new.
    pub async fn put_blob(&mut self, hash: ChunkHash, payload: &[u8]) -> Result<bool, AppError> {
        self.store
            .blob_mut()
            .put(&hash, payload)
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

    /// Whether a chunk payload is already present in CAS.
    pub async fn blob_exists(&self, hash: ChunkHash) -> Result<bool, AppError> {
        self.store
            .blob()
            .contains(&hash)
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

    /// Create `name` at `commit`, or move it when it already exists.
    pub async fn update_ref(
        &mut self,
        name: &Ref,
        commit: CommitId,
    ) -> Result<CommitRef, AppError> {
        let exists = self.store.meta().lookup_ref(name).await?.is_some();
        let meta = self.store.meta_mut();
        if exists {
            meta.move_ref(name, commit).await?;
        } else {
            meta.create_ref(name, commit).await?;
        }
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

    /// Read and verify one dimension snapshot-tree node.
    pub async fn read_dim_node(&self, hash: DimHash) -> Result<DimNode, AppError> {
        self.store
            .meta()
            .read_dim_node(hash)
            .await
            .map_err(AppError::Storage)
    }

    /// Read and verify one region snapshot-tree node.
    pub async fn read_region_node(&self, hash: RegionHash) -> Result<RegionNode, AppError> {
        self.store
            .meta()
            .read_region_node(hash)
            .await
            .map_err(AppError::Storage)
    }

    /// Every present chunk entry of a commit's snapshot.
    pub async fn commit_chunks(&self, commit: CommitId) -> Result<Vec<CommitEntry>, AppError> {
        let mut entries = Vec::new();
        self.store
            .meta()
            .visit_commit_chunks(commit, |entry| {
                entries.push(*entry);
                true
            })
            .await
            .map_err(AppError::Storage)?;
        Ok(entries)
    }

    /// Whether `ancestor` is `descendant` or one of its ancestors.
    pub async fn is_ancestor(
        &self,
        ancestor: CommitId,
        descendant: CommitId,
    ) -> Result<bool, AppError> {
        sekai_storage::graph::is_ancestor(self.store.meta(), ancestor, descendant)
            .await
            .map_err(commit_error)
    }
}
