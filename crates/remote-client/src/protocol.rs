//! Shared wire-protocol types and constants (ADR-0041).
//!
//! The client and server both use these serde types, serialized as a
//! sequence of postcard records so the framing and record kinds cannot
//! drift apart.

use alloc::string::String;
use alloc::vec::Vec;
use sekai_util::{ChunkHash, CommitId, DimHash, RegionHash, RootHash};
use serde::{Deserialize, Serialize};

/// The only wire protocol version this implementation speaks.
pub const PROTOCOL_VERSION: u32 = 2;

/// The hash algorithm named by every advertisement.
pub const HASH_ALGORITHM: &str = "blake3-256";

/// Largest single object payload in an object stream (2 MiB).
///
/// Sized so one hosted object fits in a storage row and the Workers memory
/// budget. Root and region nodes are bounded, but a dimension node carries one
/// 44-byte entry per region, so dimensions with more than roughly 47,600
/// entries are unsupported until the tree codec shards dimension nodes.
pub const MAX_OBJECT_LEN: u64 = 2 * 1024 * 1024;

/// Largest complete object-stream payload for one fetch (32 MiB).
///
/// Fetch has no pagination or resume, so this cap intentionally bounds the
/// entire fetch payload and keeps the buffered response within the Workers
/// memory budget. The client may split larger `want` lists across requests,
/// but the combined response bytes across those batches share this cap. A
/// closure above the cap fails with `413 response_too_large`.
pub const MAX_RESPONSE_LEN: usize = 32 * 1024 * 1024;

/// Largest number of hashes accepted in one fetch `want` or `have` list.
///
/// Keeping the limit shared stops the HTTP client and hosted server from
/// drifting apart. The client splits larger `want` sets across requests and
/// trims `have` (a hint whose omission only re-sends objects).
pub const MAX_LIST_HASHES: usize = 1024;

/// One record in the fetch/push object stream.
///
/// Records are serialized sequentially with postcard; the enum variant is the
/// record kind and every field is a typed Rust value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ObjectRecord {
    /// Push-only command record; never valid in a fetch response.
    Commands(String),
    /// A captured chunk payload keyed by its normalized chunk hash.
    Blob {
        /// Normalized chunk hash.
        hash: ChunkHash,
        /// Captured chunk payload.
        payload: Vec<u8>,
    },
    /// A root snapshot-tree node.
    Root {
        /// Canonical node hash.
        hash: RootHash,
        /// Canonical node bytes.
        payload: Vec<u8>,
    },
    /// A dimension snapshot-tree node.
    Dim {
        /// Canonical node hash.
        hash: DimHash,
        /// Canonical node bytes.
        payload: Vec<u8>,
    },
    /// A region snapshot-tree node.
    Region {
        /// Canonical node hash.
        hash: RegionHash,
        /// Canonical node bytes.
        payload: Vec<u8>,
    },
    /// A commit record.
    Commit(CommitRecord),
}

impl ObjectRecord {
    /// The raw object payload length carried by content records.
    pub const fn payload_len(&self) -> Option<usize> {
        match self {
            Self::Blob { payload, .. }
            | Self::Root { payload, .. }
            | Self::Dim { payload, .. }
            | Self::Region { payload, .. } => Some(payload.len()),
            Self::Commands(_) | Self::Commit(_) => None,
        }
    }
}

/// A commit record's typed fields. The client recomputes the commit hash from
/// these fields and requires it to equal `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitRecord {
    /// Content-addressed commit identifier.
    pub id: CommitId,
    /// Creation time as Unix millis.
    pub created_at_ms: u64,
    /// Parent commit IDs in canonical ascending order.
    pub parents: Vec<CommitId>,
    /// Root of the complete snapshot tree this commit names.
    pub root: RootHash,
}
