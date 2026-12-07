//! In-memory secret store for tests, mirroring `sekai-storage`'s
//! feature-gated fake. Compiled only for this crate's own tests or with the
//! `testing` feature; a normal build never carries it.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

static MEMORY: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// Replace the OS keyring with a process-wide in-memory map.
///
/// Idempotent: an already-installed map keeps its entries, so parallel
/// tests sharing the process never wipe each other's credentials (use
/// distinct remotes).
pub fn use_memory_store() {
    let mut memory = lock();
    if memory.is_none() {
        *memory = Some(HashMap::new());
    }
}

/// The installed map, or `None` when the OS keyring is in charge. A poisoned
/// lock only means a test panicked mid-update; the map itself stays usable.
pub(crate) fn lock() -> MutexGuard<'static, Option<HashMap<String, String>>> {
    MEMORY.lock().unwrap_or_else(PoisonError::into_inner)
}
