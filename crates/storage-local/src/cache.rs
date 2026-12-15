//! Sled-backed region-proof cache (the `cache/` keyspace).
//!
//! Entries map a region node hash (the `region_tree` primary key) to the
//! content hash of the undecomposed `.mca` image that produced it. Only the
//! 32-byte hash is stored: the file-level change check re-reads the live file
//! and compares digests, so the image bytes are never consulted (ADR-0051).
//! Dropping them keeps a whole-world commit from writing a second copy of the
//! world into derived state nothing reads.
//!
//! The cache is derived state, so its crash order is the opposite of the blob
//! store's: a torn write leaves at most a missing entry. `sync` is advisory
//! for the same reason.
//!
//! sled admits a single opener per keyspace: `open` takes an exclusive session
//! lock, and opening the same path again fails while the first handle lives.
//! Clones of an opened handle share that session, so workers may populate the
//! cache concurrently.
//!
//! sled is a synchronous embedded database, so every operation runs on the
//! runtime's blocking pool, never inline on an async worker.

use std::path::Path;

use sekai_storage::{CacheStore, StorageError, io_error};
use sekai_util::RegionHash;

/// Map a backend failure into the shared storage error.
fn db_err(source: sled::Error) -> StorageError {
    StorageError::backend("sled", source)
}

/// Map a blocking-task failure (cancellation or panic) into the shared error.
fn join_err(source: tokio::task::JoinError) -> StorageError {
    StorageError::backend("sled", source)
}

/// Run one blocking sled operation on the runtime's blocking pool.
async fn blocking<T, F>(f: F) -> Result<T, StorageError>
where
    F: FnOnce() -> Result<T, StorageError> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f).await.map_err(join_err)?
}

/// Region-proof cache backed by the sled keyspace at `<store>/cache`.
#[derive(Debug, Clone)]
pub struct SledCache {
    db: sled::Db,
}

impl SledCache {
    /// Open the keyspace at `path`, creating it when missing.
    ///
    /// The parent directory must already exist; this type never creates it
    /// (directory layout is the store's concern). While another handle holds
    /// the keyspace, this fails instead of waiting: sled admits one opener.
    pub(crate) async fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = path.as_ref().to_path_buf();
        if !path.parent().is_some_and(Path::is_dir) {
            return Err(io_error(
                path.display().to_string(),
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "parent directory does not exist",
                ),
            ));
        }
        let opened = path.clone();
        let db = tokio::task::spawn_blocking(move || {
            sled::Config::new().path(opened).open().map_err(db_err)
        })
        .await
        .map_err(join_err)??;
        Ok(Self { db })
    }
}

impl CacheStore for SledCache {
    type Error = StorageError;

    /// Store the content hash; `true` when newly inserted.
    ///
    /// The compare-and-swap from absent makes a concurrent duplicate an
    /// idempotent `false` (first entry wins). Any image hash that produced the
    /// region node is a valid representative, so a racer never errors.
    async fn put(&mut self, region: RegionHash, mca_hash: [u8; 32]) -> Result<bool, Self::Error> {
        let key = *region.as_bytes();
        let db = self.db.clone();
        blocking(move || {
            let swapped = db
                .compare_and_swap(key, None::<&[u8]>, Some(&mca_hash[..]))
                .map_err(db_err)?;
            Ok(swapped.is_ok())
        })
        .await
    }

    async fn mca_hash(&self, region: RegionHash) -> Result<Option<[u8; 32]>, Self::Error> {
        let key = *region.as_bytes();
        let db = self.db.clone();
        blocking(move || {
            let Some(bytes) = db.get(key).map_err(db_err)? else {
                return Ok(None);
            };
            let len = bytes.len();
            let digest: [u8; 32] = bytes
                .as_ref()
                .try_into()
                .map_err(|_| StorageError::InvalidHashLength { len })?;
            Ok(Some(digest))
        })
        .await
    }

    /// Advisory flush: the cache is derived, so this only keeps the log
    /// small, never guards a crash order.
    async fn sync(&mut self) -> Result<(), Self::Error> {
        let db = self.db.clone();
        blocking(move || db.flush().map_err(db_err).map(drop)).await
    }

    /// Wipe every entry: a reader never sees a stale hash, and the keyspace
    /// stays openable afterwards. The count is the key count, since every
    /// entry holds exactly one hash.
    async fn clear(&mut self) -> Result<u64, Self::Error> {
        let db = self.db.clone();
        blocking(move || {
            let keys = db
                .iter()
                .keys()
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_err)?;
            let removed = keys.len() as u64;
            for key in &keys {
                db.remove(key).map_err(db_err)?;
            }
            db.flush().map_err(db_err)?;
            Ok(removed)
        })
        .await
    }
}
