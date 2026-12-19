//! Sled-backed content-addressed blob store (the `blobs/` keyspace).
//!
//! Blobs are the raw sector payloads ingest captured, keyed by their hash and
//! never rewritten. They live in the default tree of a sled keyspace beside
//! `meta.sqlite`, so the store stays a single directory, moved and backed up
//! as a unit.
//!
//! Durability follows the architecture's crash order. A `put` appends to
//! sled's log without fsyncing on its own; `sync` is the batched barrier
//! (`sled::Db::flush`), which callers run before any metadata commit names
//! the new blobs.
//!
//! sled admits a single opener per keyspace: `open` takes an exclusive
//! session lock, and opening the same path again fails while the first
//! handle lives. Clones of an opened handle share that session, so ingest
//! workers still share the CAS without exclusion.
//!
//! sled is a synchronous embedded database, so every operation runs on the
//! runtime's blocking pool, never inline on an async worker.

use std::path::Path;

use sekai_storage::{BlobStore, StorageError, io_error};
use sekai_util::ChunkHash;

/// Map a backend failure into the shared storage error.
fn db_err(source: sled::Error) -> StorageError {
    StorageError::backend("sled", source)
}

/// Map a blocking-task failure (cancellation or panic) into the shared error.
fn join_err(source: tokio::task::JoinError) -> StorageError {
    StorageError::backend("sled", source)
}

/// Build the missing-blob error once, for both trait sides.
const fn missing(hash: &ChunkHash) -> StorageError {
    StorageError::BlobMissing { hex: *hash }
}

/// Cap on the blob page cache, and budget when total RAM is unknown.
const CACHE_CAPACITY_CAP: u64 = 4 * 1024 * 1024 * 1024;

/// Host physical memory in bytes, or `None` when it cannot be determined.
#[cfg(all(unix, not(target_os = "macos")))]
fn host_memory() -> Option<u64> {
    // SAFETY: `sysconf` queries host configuration and takes no pointers.
    let (pages, page_size) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGE_SIZE),
        )
    };
    let pages = u64::try_from(pages).ok()?;
    let page_size = u64::try_from(page_size).ok()?;
    if pages == 0 || page_size == 0 {
        return None;
    }
    pages.checked_mul(page_size)
}

/// Host physical memory in bytes, or `None` when it cannot be determined.
#[cfg(target_os = "macos")]
fn host_memory() -> Option<u64> {
    let mut bytes: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: `bytes` and `len` are valid out-parameters for the `u64`
    // `hw.memsize` sysctl; the remaining arguments are null/zero.
    let ok = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut bytes).cast::<std::ffi::c_void>(),
            &raw mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (ok == 0 && bytes > 0).then_some(bytes)
}

/// Host physical memory in bytes, or `None` when it cannot be determined.
#[cfg(windows)]
fn host_memory() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut status = MEMORYSTATUSEX {
        dwLength: u32::try_from(std::mem::size_of::<MEMORYSTATUSEX>()).ok()?,
        ..Default::default()
    };
    // SAFETY: `status` is initialized and its `dwLength` names its size,
    // as the API requires.
    let ok = unsafe { GlobalMemoryStatusEx(&raw mut status) };
    (ok != 0).then_some(status.ullTotalPhys)
}

/// Host physical memory in bytes, or `None` when it cannot be determined.
#[cfg(not(any(unix, windows)))]
fn host_memory() -> Option<u64> {
    None
}

/// Parse a cgroup memory limit file (`max`/unparsable means unlimited).
#[cfg(target_os = "linux")]
fn parse_memory_limit(contents: &str) -> Option<u64> {
    let bytes: u64 = contents.trim().parse().ok()?;
    (bytes > 0).then_some(bytes)
}

/// Read a cgroup memory limit file, ignoring unlimited or missing files.
#[cfg(target_os = "linux")]
fn read_memory_limit(path: impl AsRef<Path>) -> Option<u64> {
    parse_memory_limit(&std::fs::read_to_string(path).ok()?)
}

/// Smallest memory limit along `relative` and its ancestors under `root`.
///
/// Cgroup limits are hierarchical, so any ancestor's narrower limit also
/// applies to this process.
#[cfg(target_os = "linux")]
fn cgroup_path_limit(root: impl AsRef<Path>, relative: &str, file: &str) -> Option<u64> {
    let root = root.as_ref();
    let mut dir = root.join(relative);
    let mut limit = None;
    loop {
        if let Some(bytes) = read_memory_limit(dir.join(file)) {
            limit = Some(limit.map_or(bytes, |current: u64| current.min(bytes)));
        }
        if dir == root || !dir.pop() {
            break;
        }
    }
    limit
}

/// Memory limit from one `/proc/self/cgroup` entry.
#[cfg(target_os = "linux")]
fn cgroup_entry_limit(line: &str) -> Option<u64> {
    let mut fields = line.splitn(3, ':');
    fields.next()?;
    let controllers = fields.next()?;
    let relative = fields.next()?.trim_start_matches('/');
    if controllers.is_empty() {
        // cgroup v2 unified hierarchy.
        cgroup_path_limit(Path::new("/sys/fs/cgroup"), relative, "memory.max")
    } else if controllers.split(',').any(|name| name == "memory") {
        // cgroup v1 memory controller.
        cgroup_path_limit(
            Path::new("/sys/fs/cgroup/memory"),
            relative,
            "memory.limit_in_bytes",
        )
    } else {
        None
    }
}

/// Container memory limit from cgroup v1/v2, or `None` when unlimited/absent.
#[cfg(target_os = "linux")]
fn cgroup_memory_limit() -> Option<u64> {
    std::fs::read_to_string("/proc/self/cgroup")
        .ok()?
        .lines()
        .filter_map(cgroup_entry_limit)
        .min()
}

/// Memory available to the process: host RAM clamped by any container limit,
/// or `None` when neither can be reported.
fn total_memory() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        match (host_memory(), cgroup_memory_limit()) {
            (Some(host), Some(limit)) => Some(host.min(limit)),
            (host, limit) => host.or(limit),
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        host_memory()
    }
}

/// Page-cache budget: a quarter of total RAM, capped at 4 GiB.
const fn cache_capacity_for(total_memory: u64) -> u64 {
    let quarter = total_memory / 4;
    if quarter < CACHE_CAPACITY_CAP {
        quarter
    } else {
        CACHE_CAPACITY_CAP
    }
}

/// Page-cache capacity from the host's total RAM.
fn cache_capacity() -> u64 {
    total_memory().map_or(CACHE_CAPACITY_CAP, cache_capacity_for)
}

/// Run one blocking sled operation on the runtime's blocking pool.
async fn blocking<T, F>(db: sled::Db, f: F) -> Result<T, StorageError>
where
    F: FnOnce(sled::Db) -> Result<T, StorageError> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(move || f(db))
        .await
        .map_err(join_err)?
}

/// Content-addressed blob store backed by the sled keyspace at `<store>/blobs`.
#[derive(Debug, Clone)]
pub struct SledBlob {
    db: sled::Db,
}

impl SledBlob {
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
            sled::Config::new()
                .path(opened)
                // A whole-world CAS grows to millions of keys; budget a
                // quarter of host RAM (capped at 4 GiB) for the page cache
                // so probe reads stay memory-resident without starving the
                // world's own pages.
                .cache_capacity(cache_capacity())
                // A longer background flush interval batches fsyncs; the
                // commit's own `sync` remains the durability barrier before
                // metadata.
                .flush_every_ms(Some(2000))
                .open()
                .map_err(db_err)
        })
        .await
        .map_err(join_err)??;
        Ok(Self { db })
    }
}

impl BlobStore for SledBlob {
    type Error = StorageError;

    async fn contains(&self, hash: &ChunkHash) -> Result<bool, Self::Error> {
        let key = *hash.as_bytes();
        blocking(self.db.clone(), move |db| {
            db.contains_key(key).map_err(db_err)
        })
        .await
    }

    /// One blocking-pool hop for every probe in the batch.
    async fn contains_batch(&self, hashes: &[ChunkHash]) -> Result<Vec<bool>, Self::Error> {
        if hashes.is_empty() {
            return Ok(Vec::new());
        }
        let keys: Vec<[u8; 32]> = hashes.iter().map(|hash| *hash.as_bytes()).collect();
        blocking(self.db.clone(), move |db| {
            keys.iter()
                .map(|key| db.contains_key(key).map_err(db_err))
                .collect()
        })
        .await
    }

    async fn fetch_into(&self, hash: &ChunkHash, out: &mut Vec<u8>) -> Result<(), Self::Error> {
        let key = *hash.as_bytes();
        let payload = blocking(self.db.clone(), move |db| db.get(key).map_err(db_err)).await?;
        out.clear();
        let payload = payload.ok_or_else(|| missing(hash))?;
        out.extend_from_slice(&payload);
        Ok(())
    }

    /// Store `payload` under `hash`; `true` when newly inserted.
    ///
    /// The compare-and-swap from absent makes a concurrent duplicate a
    /// deduplicated report (ADR-0004): the first value wins and its payload
    /// is identical by construction (content-addressed), so a racer never
    /// errors and never rewrites bytes under an existing hash.
    async fn put(&mut self, hash: &ChunkHash, payload: &[u8]) -> Result<bool, Self::Error> {
        let key = *hash.as_bytes();
        let payload = payload.to_vec();
        blocking(self.db.clone(), move |db| {
            let swapped = db
                .compare_and_swap(key, None::<&[u8]>, Some(payload))
                .map_err(db_err)?;
            Ok(swapped.is_ok())
        })
        .await
    }

    /// One blocking-pool hop for the whole batch, then an insert-if-absent
    /// loop. The compare-and-swap from absent keeps the never-rewrite
    /// contract (ADR-0024): an existing hash reports deduplicated without
    /// changing its bytes, in the same single tree navigation as a
    /// probe-then-insert.
    async fn put_batch(&mut self, writes: Vec<(ChunkHash, Vec<u8>)>) -> Result<usize, Self::Error> {
        if writes.is_empty() {
            return Ok(0);
        }
        blocking(self.db.clone(), move |db| {
            let mut inserted = 0;
            for (hash, payload) in writes {
                let key = *hash.as_bytes();
                let newly_inserted = db
                    .compare_and_swap(key, None::<&[u8]>, Some(payload))
                    .map_err(db_err)?
                    .is_ok();
                inserted += usize::from(newly_inserted);
            }
            Ok(inserted)
        })
        .await
    }

    /// Batched durability barrier: fsync sled's log.
    ///
    /// `put` only appends to the log, so this is what makes the blobs
    /// crash-durable before the metadata commit names them.
    async fn sync(&mut self) -> Result<(), Self::Error> {
        blocking(self.db.clone(), |db| db.flush().map_err(db_err).map(drop)).await
    }

    async fn visit_blobs<F>(&self, mut visit: F) -> Result<(), Self::Error>
    where
        F: FnMut(&ChunkHash) -> bool + Send,
    {
        // The visitor is not `'static`, so it cannot cross into the blocking
        // task: collect the hashes there (sled iterates in stable key order)
        // and visit them on this side.
        let hashes = blocking(self.db.clone(), |db| {
            let mut hashes = Vec::new();
            for entry in db.iter() {
                let (key, _) = entry.map_err(db_err)?;
                let len = key.len();
                let bytes: [u8; 32] = key
                    .as_ref()
                    .try_into()
                    .map_err(|_| StorageError::InvalidHashLength { len })?;
                hashes.push(ChunkHash::new(bytes));
            }
            Ok(hashes)
        })
        .await?;
        for hash in &hashes {
            if !visit(hash) {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{CACHE_CAPACITY_CAP, cache_capacity, cache_capacity_for, total_memory};

    #[cfg(target_os = "linux")]
    use super::parse_memory_limit;

    #[cfg(target_os = "linux")]
    #[test]
    fn cgroup_memory_limit_parses_bytes_and_ignores_unlimited() {
        assert_eq!(parse_memory_limit("536870912\n"), Some(536_870_912));
        assert_eq!(parse_memory_limit("max\n"), None);
        assert_eq!(parse_memory_limit("0\n"), None);
        assert_eq!(parse_memory_limit("not-a-number"), None);
    }

    #[test]
    fn cache_capacity_for_scales_with_ram_and_caps_at_four_gib() {
        assert_eq!(cache_capacity_for(0), 0);
        assert_eq!(
            cache_capacity_for(4 * 1024 * 1024 * 1024),
            1024 * 1024 * 1024
        );
        assert_eq!(
            cache_capacity_for(8 * 1024 * 1024 * 1024),
            2 * 1024 * 1024 * 1024
        );
        assert_eq!(
            cache_capacity_for(16 * 1024 * 1024 * 1024),
            CACHE_CAPACITY_CAP
        );
        assert_eq!(cache_capacity_for(u64::MAX), CACHE_CAPACITY_CAP);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn host_reports_total_memory() {
        assert!(total_memory().is_some_and(|bytes| bytes > 0));
    }

    #[test]
    fn cache_capacity_stays_within_the_cap() {
        let capacity = cache_capacity();
        assert!(capacity > 0);
        assert!(capacity <= CACHE_CAPACITY_CAP);
    }
}
