//! Canonical snapshot-tree codec and the generic operations over it.
//!
//! The stored bytes are the hash preimage: each node is its sorted entry array,
//! and its digest covers a level-specific domain tag followed by those bytes.
//! Nodes only name the level below, so the reference graph is a layered DAG by
//! construction.
//!
//! The merge, lookup, walk, and diff algorithms below are generic over
//! [`MetaStore`]: backends run them to implement the trait's snapshot reads
//! and incremental commit, and callers use them directly for tree queries.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use core::fmt;

use sekai_util::{
    ApplyOutcome, ChunkHash, CommitEntry, CommitId, DimHash, Dimension, RegionHash, RegionKey,
    RegionKind, RootHash, chunk_coord::ChunkCoord, hash_bytes,
};

use crate::meta::{MetaStore, Repository};

const ROOT_DOMAIN: &[u8] = b"sekai-root-tree-v1\0";
const DIM_DOMAIN: &[u8] = b"sekai-dim-tree-v1\0";
const REGION_DOMAIN: &[u8] = b"sekai-region-tree-v1\0";

const ROOT_ENTRY_LEN: usize = 4 + 32;
const DIM_ENTRY_LEN: usize = 4 + 4 + 4 + 32;
const REGION_ENTRY_LEN: usize = 1 + 1 + 32;

/// Tree level, for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeLevel {
    /// Root node.
    Root,
    /// Dimension node.
    Dim,
    /// Region node.
    Region,
}

impl fmt::Display for NodeLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Root => f.write_str("root"),
            Self::Dim => f.write_str("dim"),
            Self::Region => f.write_str("region"),
        }
    }
}

/// A stored tree node failed its canonical encoding or hash check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeError {
    /// Node bytes are not a whole number of fixed-width entries.
    BadLength {
        /// Level that failed.
        level: NodeLevel,
        /// Observed byte length.
        len: usize,
    },
    /// Entries are not in strict coordinate order.
    OutOfOrder {
        /// Level that failed.
        level: NodeLevel,
    },
    /// Two entries name the same key.
    Duplicate {
        /// Level that failed.
        level: NodeLevel,
    },
    /// A dimension entry carries an unknown region-kind code.
    UnknownKind {
        /// Raw code read from the node.
        kind: i32,
    },
    /// A region entry names a local coordinate outside `0..32`.
    InvalidLocalCoord {
        /// Local chunk X.
        cx: u8,
        /// Local chunk Z.
        cz: u8,
    },
    /// Stored bytes do not hash to the key that named them.
    HashMismatch {
        /// Level that failed.
        level: NodeLevel,
    },
}

impl fmt::Display for TreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadLength { level, len } => {
                write!(f, "{level} node has invalid length {len}")
            }
            Self::OutOfOrder { level } => write!(f, "{level} node entries are not sorted"),
            Self::Duplicate { level } => write!(f, "{level} node has duplicate keys"),
            Self::UnknownKind { kind } => write!(f, "dim node has unknown region kind {kind}"),
            Self::InvalidLocalCoord { cx, cz } => {
                write!(f, "region node has invalid local coordinate {cx},{cz}")
            }
            Self::HashMismatch { level } => write!(f, "{level} node hash does not match its key"),
        }
    }
}

impl core::error::Error for TreeError {}

fn tagged_hash(tag: &[u8], node: &[u8]) -> [u8; 32] {
    let mut input = Vec::with_capacity(tag.len() + node.len());
    input.extend_from_slice(tag);
    input.extend_from_slice(node);
    hash_bytes(&input)
}

fn push_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_be_bytes());
}

const fn read_i32(bytes: &[u8], offset: usize) -> i32 {
    i32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn read_hash(bytes: &[u8], offset: usize) -> [u8; 32] {
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&bytes[offset..offset + 32]);
    hash
}

/// One root-node entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RootEntry {
    /// Dimension namespace code.
    dim: i32,
    /// Hash of the dimension's node.
    hash: DimHash,
}

impl RootEntry {
    /// Dimension namespace code.
    pub const fn dim(&self) -> i32 {
        self.dim
    }

    /// Hash of the dimension's node.
    pub const fn hash(&self) -> DimHash {
        self.hash
    }
}

/// Canonical root node.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootNode {
    entries: Vec<RootEntry>,
}

impl RootNode {
    /// Build a canonical node: entries sort by dimension, duplicates collapse.
    fn new(mut entries: Vec<RootEntry>) -> Self {
        entries.sort_by_key(|entry| entry.dim);
        entries.dedup_by_key(|entry| entry.dim);
        Self { entries }
    }

    /// Entries in canonical order.
    pub fn entries(&self) -> &[RootEntry] {
        &self.entries
    }

    /// Hash of the dimension node, if present.
    pub fn get(&self, dim: i32) -> Option<DimHash> {
        self.entries
            .binary_search_by_key(&dim, |entry| entry.dim)
            .ok()
            .map(|index| self.entries[index].hash)
    }

    /// Canonical encoding (the hash preimage without the domain tag).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.entries.len() * ROOT_ENTRY_LEN);
        for entry in &self.entries {
            push_i32(&mut out, entry.dim);
            out.extend_from_slice(entry.hash.as_bytes());
        }
        out
    }

    /// Node digest.
    fn hash(&self) -> RootHash {
        RootHash::new(tagged_hash(ROOT_DOMAIN, &self.encode()))
    }

    /// Decode and verify a stored root node.
    pub fn decode(bytes: &[u8], expected: RootHash) -> Result<Self, TreeError> {
        if !bytes.len().is_multiple_of(ROOT_ENTRY_LEN) {
            return Err(TreeError::BadLength {
                level: NodeLevel::Root,
                len: bytes.len(),
            });
        }
        if tagged_hash(ROOT_DOMAIN, bytes) != *expected.as_bytes() {
            return Err(TreeError::HashMismatch {
                level: NodeLevel::Root,
            });
        }
        let mut entries = Vec::with_capacity(bytes.len() / ROOT_ENTRY_LEN);
        let mut previous: Option<i32> = None;
        for chunk in bytes.as_chunks::<ROOT_ENTRY_LEN>().0 {
            let dim = read_i32(chunk, 0);
            if previous.is_some_and(|prev| prev >= dim) {
                return Err(if previous == Some(dim) {
                    TreeError::Duplicate {
                        level: NodeLevel::Root,
                    }
                } else {
                    TreeError::OutOfOrder {
                        level: NodeLevel::Root,
                    }
                });
            }
            previous = Some(dim);
            entries.push(RootEntry {
                dim,
                hash: DimHash::new(read_hash(chunk, 4)),
            });
        }
        Ok(Self { entries })
    }
}

/// One dimension-node entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct DimEntry {
    /// Region family.
    kind: RegionKind,
    /// Region X.
    rx: i32,
    /// Region Z.
    rz: i32,
    /// Hash of the region's node.
    hash: RegionHash,
}

/// Canonical dimension node.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DimNode {
    entries: Vec<DimEntry>,
}

fn dim_key(entry: &DimEntry) -> (i32, i32, i32) {
    (i32::from(entry.kind.raw()), entry.rx, entry.rz)
}

impl DimEntry {
    /// Region family.
    pub const fn kind(&self) -> RegionKind {
        self.kind
    }

    /// Region X.
    pub const fn rx(&self) -> i32 {
        self.rx
    }

    /// Region Z.
    pub const fn rz(&self) -> i32 {
        self.rz
    }

    /// Hash of the region's node.
    pub const fn hash(&self) -> RegionHash {
        self.hash
    }
}

impl DimNode {
    /// Build a canonical node: entries sort by `(kind, rx, rz)`.
    fn new(mut entries: Vec<DimEntry>) -> Self {
        entries.sort_by_key(dim_key);
        entries.dedup_by_key(|entry| (i32::from(entry.kind.raw()), entry.rx, entry.rz));
        Self { entries }
    }

    /// Entries in canonical order.
    pub fn entries(&self) -> &[DimEntry] {
        &self.entries
    }

    /// Hash of the region node, if present.
    pub fn get(&self, kind: RegionKind, rx: i32, rz: i32) -> Option<RegionHash> {
        let key = (i32::from(kind.raw()), rx, rz);
        self.entries
            .binary_search_by_key(&key, dim_key)
            .ok()
            .map(|index| self.entries[index].hash)
    }

    /// Canonical encoding (the hash preimage without the domain tag).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.entries.len() * DIM_ENTRY_LEN);
        for entry in &self.entries {
            push_i32(&mut out, i32::from(entry.kind.raw()));
            push_i32(&mut out, entry.rx);
            push_i32(&mut out, entry.rz);
            out.extend_from_slice(entry.hash.as_bytes());
        }
        out
    }

    /// Node digest.
    fn hash(&self) -> DimHash {
        DimHash::new(tagged_hash(DIM_DOMAIN, &self.encode()))
    }

    /// Decode and verify a stored dimension node.
    pub fn decode(bytes: &[u8], expected: DimHash) -> Result<Self, TreeError> {
        if !bytes.len().is_multiple_of(DIM_ENTRY_LEN) {
            return Err(TreeError::BadLength {
                level: NodeLevel::Dim,
                len: bytes.len(),
            });
        }
        if tagged_hash(DIM_DOMAIN, bytes) != *expected.as_bytes() {
            return Err(TreeError::HashMismatch {
                level: NodeLevel::Dim,
            });
        }
        let mut entries = Vec::with_capacity(bytes.len() / DIM_ENTRY_LEN);
        let mut previous: Option<(i32, i32, i32)> = None;
        for chunk in bytes.as_chunks::<DIM_ENTRY_LEN>().0 {
            let raw_kind = read_i32(chunk, 0);
            let kind =
                RegionKind::new(raw_kind).map_err(|_| TreeError::UnknownKind { kind: raw_kind })?;
            let rx = read_i32(chunk, 4);
            let rz = read_i32(chunk, 8);
            let key = (raw_kind, rx, rz);
            if previous.is_some_and(|prev| prev >= key) {
                return Err(if previous == Some(key) {
                    TreeError::Duplicate {
                        level: NodeLevel::Dim,
                    }
                } else {
                    TreeError::OutOfOrder {
                        level: NodeLevel::Dim,
                    }
                });
            }
            previous = Some(key);
            entries.push(DimEntry {
                kind,
                rx,
                rz,
                hash: RegionHash::new(read_hash(chunk, 12)),
            });
        }
        Ok(Self { entries })
    }
}

/// One region-node entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RegionEntry {
    /// Local chunk X (`0..32`).
    pub cx: u8,
    /// Local chunk Z (`0..32`).
    pub cz: u8,
    /// CAS key of the chunk payload.
    pub hash: ChunkHash,
}

/// Canonical region node.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegionNode {
    entries: Vec<RegionEntry>,
}

impl RegionNode {
    /// Build a canonical node: entries sort by local coordinate.
    pub fn new(mut entries: Vec<RegionEntry>) -> Self {
        entries.sort_by_key(|entry| (entry.cx, entry.cz));
        entries.dedup_by_key(|entry| (entry.cx, entry.cz));
        Self { entries }
    }

    /// Entries in canonical order.
    pub fn entries(&self) -> &[RegionEntry] {
        &self.entries
    }

    /// Hash of the chunk at a local slot.
    pub fn get(&self, cx: u8, cz: u8) -> Option<ChunkHash> {
        self.entries
            .binary_search_by_key(&(cx, cz), |entry| (entry.cx, entry.cz))
            .ok()
            .map(|index| self.entries[index].hash)
    }

    /// Canonical encoding (the hash preimage without the domain tag).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.entries.len() * REGION_ENTRY_LEN);
        for entry in &self.entries {
            out.push(entry.cx);
            out.push(entry.cz);
            out.extend_from_slice(entry.hash.as_bytes());
        }
        out
    }

    /// Node digest.
    pub fn hash(&self) -> RegionHash {
        RegionHash::new(tagged_hash(REGION_DOMAIN, &self.encode()))
    }

    /// Decode and verify a stored region node.
    pub fn decode(bytes: &[u8], expected: RegionHash) -> Result<Self, TreeError> {
        if !bytes.len().is_multiple_of(REGION_ENTRY_LEN) {
            return Err(TreeError::BadLength {
                level: NodeLevel::Region,
                len: bytes.len(),
            });
        }
        if tagged_hash(REGION_DOMAIN, bytes) != *expected.as_bytes() {
            return Err(TreeError::HashMismatch {
                level: NodeLevel::Region,
            });
        }
        let mut entries = Vec::with_capacity(bytes.len() / REGION_ENTRY_LEN);
        let mut previous: Option<(u8, u8)> = None;
        for chunk in bytes.as_chunks::<REGION_ENTRY_LEN>().0 {
            let cx = chunk[0];
            let cz = chunk[1];
            if cx >= 32 || cz >= 32 {
                return Err(TreeError::InvalidLocalCoord { cx, cz });
            }
            let key = (cx, cz);
            if previous.is_some_and(|prev| prev >= key) {
                return Err(if previous == Some(key) {
                    TreeError::Duplicate {
                        level: NodeLevel::Region,
                    }
                } else {
                    TreeError::OutOfOrder {
                        level: NodeLevel::Region,
                    }
                });
            }
            previous = Some(key);
            entries.push(RegionEntry {
                cx,
                cz,
                hash: ChunkHash::new(read_hash(chunk, 2)),
            });
        }
        Ok(Self { entries })
    }
}

/// Nodes written by one commit, children before parents.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TreeNodes {
    /// Root nodes by hash.
    pub root: BTreeMap<RootHash, Vec<u8>>,
    /// Dimension nodes by hash.
    pub dim: BTreeMap<DimHash, Vec<u8>>,
    /// Region nodes by hash.
    pub region: BTreeMap<RegionHash, Vec<u8>>,
}

/// Empty tree as a stored root node.
pub fn empty_tree() -> (RootHash, TreeNodes) {
    let node = RootNode::default();
    let hash = node.hash();
    let mut nodes = TreeNodes::default();
    nodes.root.insert(hash, node.encode());
    (hash, nodes)
}

#[allow(clippy::cast_possible_truncation)]
const fn local_slot(coord: ChunkCoord) -> (u8, u8) {
    // `rem_euclid(32)` is always in `0..32`, so the cast cannot truncate.
    (coord.x.rem_euclid(32) as u8, coord.z.rem_euclid(32) as u8)
}

fn coord_from_parts(dim: i32, kind: RegionKind, rx: i32, rz: i32, cx: u8, cz: u8) -> ChunkCoord {
    ChunkCoord::new(
        Dimension::new(dim),
        kind,
        rx * 32 + i32::from(cx),
        rz * 32 + i32::from(cz),
    )
}

type RegionKeyParts = (RegionKind, i32, i32);
type SlotChanges = BTreeMap<(u8, u8), Option<ChunkHash>>;
type RegionChanges = BTreeMap<RegionKeyParts, SlotChanges>;

/// Build the nodes a commit writes by merging `entries` into its parent tree.
///
/// The canonical (lowest-hash) parent is the base when a merge carries
/// several parents; tree merge policy is out of scope until something
/// creates merges. Out-of-scope subtrees are never read: only the changed
/// regions and their dim nodes are loaded, and every unchanged hash is
/// reused.
async fn build_update<M: Repository>(
    meta: &M,
    parents: &[CommitId],
    entries: &[CommitEntry],
) -> Result<(RootHash, TreeNodes), M::Error> {
    let mut canonical_parents = parents.to_vec();
    canonical_parents.sort();
    canonical_parents.dedup();

    let parent_root_hash = match canonical_parents.first().copied() {
        Some(parent) => meta.lookup_commit(parent).await?.map(|commit| commit.root),
        None => None,
    };
    let (base, had_parent) = match parent_root_hash {
        Some(hash) => (meta.read_root_node(hash).await?, true),
        None => (RootNode::default(), false),
    };

    let mut root_entries: BTreeMap<i32, DimHash> = base
        .entries()
        .iter()
        .map(|entry| (entry.dim, entry.hash))
        .collect();
    let mut changes: BTreeMap<i32, RegionChanges> = BTreeMap::new();
    for entry in entries {
        let coord = entry.coord;
        let region = coord.region_x();
        let region_z = coord.region_z();
        changes
            .entry(coord.dim.raw())
            .or_default()
            .entry((coord.kind, region, region_z))
            .or_default()
            .insert(local_slot(coord), entry.blob);
    }

    // Prefetch every node the merge touches, one bulk read per level: a
    // full-world commit must not pay a backend round trip per region.
    let mut dims = Vec::new();
    let mut dim_hashes = Vec::new();
    for dim in changes.keys() {
        if let Some(hash) = root_entries.get(dim).copied() {
            dims.push(*dim);
            dim_hashes.push(hash);
        }
    }
    let mut old_dims: BTreeMap<i32, DimNode> = BTreeMap::new();
    for (dim, node) in dims
        .into_iter()
        .zip(meta.read_dim_nodes(&dim_hashes).await?)
    {
        old_dims.insert(dim, node);
    }

    let mut dim_entries: BTreeMap<i32, BTreeMap<RegionKeyParts, RegionHash>> = BTreeMap::new();
    let mut region_hashes = Vec::new();
    for (dim, region_changes) in &changes {
        let entries: BTreeMap<RegionKeyParts, RegionHash> =
            old_dims.get(dim).map_or_default(|node| {
                node.entries()
                    .iter()
                    .map(|entry| ((entry.kind, entry.rx, entry.rz), entry.hash))
                    .collect()
            });
        for region_key in region_changes.keys() {
            if let Some(hash) = entries.get(region_key).copied() {
                region_hashes.push(hash);
            }
        }
        dim_entries.insert(*dim, entries);
    }
    let region_nodes = meta.read_region_nodes(&region_hashes).await?;
    let old_regions: BTreeMap<RegionHash, RegionNode> =
        region_hashes.into_iter().zip(region_nodes).collect();

    let mut nodes = TreeNodes::default();
    for (dim, region_changes) in changes {
        let old_dim_hash = root_entries.get(&dim).copied();
        let mut dim_entries = dim_entries.remove(&dim).unwrap_or_default();
        for (region_key, slot_changes) in region_changes {
            let (kind, rx, rz) = region_key;
            let old_region_hash = dim_entries.get(&region_key).copied();
            let old_region = old_region_hash
                .and_then(|hash| old_regions.get(&hash))
                .cloned()
                .unwrap_or_default();
            let mut slots: BTreeMap<(u8, u8), ChunkHash> = old_region
                .entries()
                .iter()
                .map(|entry| ((entry.cx, entry.cz), entry.hash))
                .collect();
            for (slot, blob) in slot_changes {
                match blob {
                    Some(hash) => {
                        slots.insert(slot, hash);
                    }
                    None => {
                        slots.remove(&slot);
                    }
                }
            }
            if slots.is_empty() {
                dim_entries.remove(&region_key);
                continue;
            }
            let region = RegionNode::new(
                slots
                    .into_iter()
                    .map(|((cx, cz), hash)| RegionEntry { cx, cz, hash })
                    .collect(),
            );
            let hash = region.hash();
            if old_region_hash == Some(hash) {
                continue;
            }
            nodes.region.insert(hash, region.encode());
            dim_entries.insert((kind, rx, rz), hash);
        }

        if dim_entries.is_empty() {
            root_entries.remove(&dim);
            continue;
        }
        let dim_node = DimNode::new(
            dim_entries
                .into_iter()
                .map(|((kind, rx, rz), hash)| DimEntry { kind, rx, rz, hash })
                .collect(),
        );
        let hash = dim_node.hash();
        if old_dim_hash == Some(hash) {
            continue;
        }
        nodes.dim.insert(hash, dim_node.encode());
        root_entries.insert(dim, hash);
    }

    let root = RootNode::new(
        root_entries
            .into_iter()
            .map(|(dim, hash)| RootEntry { dim, hash })
            .collect(),
    );
    let hash = root.hash();
    if !had_parent || parent_root_hash != Some(hash) {
        nodes.root.insert(hash, root.encode());
    }
    Ok((hash, nodes))
}

/// Record `entries` as a commit, building its tree from the parent snapshot.
pub async fn apply_entries<M: MetaStore>(
    meta: &mut M,
    created_at_ms: u64,
    parents: &[CommitId],
    entries: &[CommitEntry],
) -> Result<ApplyOutcome, M::Error> {
    let (root, nodes) = build_update(meta, parents, entries).await?;
    meta.commit_tree(created_at_ms, parents, root, &nodes).await
}

/// Effective present entry for one coordinate at a commit.
pub async fn lookup_chunk<M: Repository>(
    meta: &M,
    commit: CommitId,
    coord: &ChunkCoord,
) -> Result<Option<CommitEntry>, M::Error> {
    let Some(record) = meta.lookup_commit(commit).await? else {
        return Ok(None);
    };
    let root = meta.read_root_node(record.root).await?;
    let Some(dim_hash) = root.get(coord.dim.raw()) else {
        return Ok(None);
    };
    let dim = meta.read_dim_node(dim_hash).await?;
    let (rx, rz) = (coord.region_x(), coord.region_z());
    let Some(region_hash) = dim.get(coord.kind, rx, rz) else {
        return Ok(None);
    };
    let region = meta.read_region_node(region_hash).await?;
    let (cx, cz) = local_slot(*coord);
    Ok(region
        .get(cx, cz)
        .map(|hash| CommitEntry::new(*coord, Some(hash))))
}

/// Visit every present chunk of a snapshot, in global coordinate order.
pub async fn visit_chunks<M: Repository, F>(
    meta: &M,
    commit: CommitId,
    mut visit: F,
) -> Result<(), M::Error>
where
    F: FnMut(&CommitEntry) -> bool + Send,
{
    let Some(record) = meta.lookup_commit(commit).await? else {
        return Ok(());
    };
    let root = meta.read_root_node(record.root).await?;
    // One bulk read per level: the walk costs a constant number of
    // backend reads, not one per dimension or region.
    let dim_hashes: Vec<DimHash> = root.entries().iter().map(|entry| entry.hash).collect();
    let dims = meta.read_dim_nodes(&dim_hashes).await?;
    let mut owners = Vec::new();
    let mut region_hashes = Vec::new();
    for (root_entry, dim) in root.entries().iter().zip(&dims) {
        for dim_entry in dim.entries() {
            owners.push((root_entry.dim, *dim_entry));
            region_hashes.push(dim_entry.hash);
        }
    }
    let regions = meta.read_region_nodes(&region_hashes).await?;
    let mut entries = Vec::new();
    for ((dim, dim_entry), region) in owners.into_iter().zip(regions) {
        for region_entry in region.entries() {
            let coord = coord_from_parts(
                dim,
                dim_entry.kind,
                dim_entry.rx,
                dim_entry.rz,
                region_entry.cx,
                region_entry.cz,
            );
            entries.push(CommitEntry::new(coord, Some(region_entry.hash)));
        }
    }
    entries.sort_by_key(|entry| entry.coord);
    for entry in &entries {
        if !visit(entry) {
            break;
        }
    }
    Ok(())
}

/// Change statistics of a snapshot against a base root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DiffStats {
    /// Present chunks whose blob differs from the base.
    pub(crate) fresh_chunks: usize,
    /// Chunks present in the base but absent from the snapshot.
    pub(crate) fresh_tombstones: usize,
    /// Distinct blobs among the fresh chunks.
    pub(crate) new_blobs: usize,
    /// Present chunks in the snapshot.
    pub(crate) effective_chunks: usize,
}

/// Diff a snapshot against its base region-by-region.
///
/// A matching subtree hash proves the whole subtree is unchanged, so the
/// base side is read only along changed paths; a `None` base diffs against
/// the empty snapshot. The current side is read whole because no node
/// carries a chunk count, and effective chunks need every region's size.
pub(crate) async fn diff_stats<M: Repository>(
    meta: &M,
    root: RootHash,
    base: Option<RootHash>,
) -> Result<DiffStats, M::Error> {
    let current = meta.read_root_node(root).await?;
    let previous = match base {
        Some(hash) => Some(meta.read_root_node(hash).await?),
        None => None,
    };

    let dim_hashes: Vec<DimHash> = current.entries().iter().map(|entry| entry.hash).collect();
    let dims: BTreeMap<i32, DimNode> = current
        .entries()
        .iter()
        .map(|entry| entry.dim)
        .zip(meta.read_dim_nodes(&dim_hashes).await?)
        .collect();
    let mut region_hashes: Vec<RegionHash> = dims
        .values()
        .flat_map(|dim| dim.entries().iter().map(|entry| entry.hash))
        .collect();
    region_hashes.sort();
    region_hashes.dedup();
    let regions: BTreeMap<RegionHash, RegionNode> = region_hashes
        .iter()
        .copied()
        .zip(meta.read_region_nodes(&region_hashes).await?)
        .collect();

    // Base dims whose hash differs from the current side, vanished dims
    // included; a matching hash skips the whole subtree.
    let changed: Vec<RootEntry> = previous.as_ref().map_or_default(|prev| {
        prev.entries()
            .iter()
            .filter(|entry| current.get(entry.dim) != Some(entry.hash))
            .copied()
            .collect()
    });
    let base_dim_hashes: Vec<DimHash> = changed.iter().map(|entry| entry.hash).collect();
    let base_dims: BTreeMap<i32, DimNode> = changed
        .iter()
        .map(|entry| entry.dim)
        .zip(meta.read_dim_nodes(&base_dim_hashes).await?)
        .collect();
    let mut base_region_hashes: Vec<RegionHash> = Vec::new();
    for (dim, node) in &base_dims {
        for entry in node.entries() {
            let current_hash = dims
                .get(dim)
                .and_then(|dim| dim.get(entry.kind, entry.rx, entry.rz));
            if current_hash != Some(entry.hash) {
                base_region_hashes.push(entry.hash);
            }
        }
    }
    base_region_hashes.sort();
    base_region_hashes.dedup();
    let base_regions: BTreeMap<RegionHash, RegionNode> = base_region_hashes
        .iter()
        .copied()
        .zip(meta.read_region_nodes(&base_region_hashes).await?)
        .collect();

    let mut stats = DiffStats::default();
    let mut blobs = BTreeSet::new();
    for root_entry in current.entries() {
        let Some(dim) = dims.get(&root_entry.dim) else {
            continue;
        };
        let unchanged = previous
            .as_ref()
            .is_some_and(|prev| prev.get(root_entry.dim) == Some(root_entry.hash));
        let base_dim = base_dims.get(&root_entry.dim);
        for entry in dim.entries() {
            let Some(region) = regions.get(&entry.hash) else {
                continue;
            };
            stats.effective_chunks += region.entries().len();
            let base_hash = if unchanged {
                Some(entry.hash)
            } else {
                base_dim.and_then(|dim| dim.get(entry.kind, entry.rx, entry.rz))
            };
            if base_hash == Some(entry.hash) {
                continue;
            }
            let base_region = base_hash.and_then(|hash| base_regions.get(&hash));
            for slot in region.entries() {
                if base_region.and_then(|node| node.get(slot.cx, slot.cz)) != Some(slot.hash) {
                    stats.fresh_chunks += 1;
                    blobs.insert(slot.hash);
                }
            }
            if let Some(base_region) = base_region {
                for slot in base_region.entries() {
                    if region.get(slot.cx, slot.cz).is_none() {
                        stats.fresh_tombstones += 1;
                    }
                }
            }
        }
    }
    // Regions absent from the current side take every chunk below them
    // with them: a changed dim may drop regions wholesale, and a vanished
    // dim drops all of them. Changed regions already counted their slot
    // tombstones in the walk above.
    for (dim, node) in &base_dims {
        let current_dim = dims.get(dim);
        for entry in node.entries() {
            if current_dim.is_some_and(|dim| dim.get(entry.kind, entry.rx, entry.rz).is_some()) {
                continue;
            }
            if let Some(region) = base_regions.get(&entry.hash) {
                stats.fresh_tombstones += region.entries().len();
            }
        }
    }
    stats.new_blobs = blobs.len();
    Ok(stats)
}

/// The region node hash one file's ingested chunks produce, or `None`
/// when the file holds no chunks.
///
/// The entries are the present chunks of a single file, so this is the
/// hash the file itself would name as its region node: the key the
/// commit-free cache update stores the file's image under (ADR-0033).
/// Entries without a blob name no chunk and are skipped.
pub fn file_region_hash(entries: &[CommitEntry]) -> Option<RegionHash> {
    let slots: Vec<RegionEntry> = entries
        .iter()
        .filter_map(|entry| {
            let (cx, cz) = local_slot(entry.coord);
            Some(RegionEntry {
                cx,
                cz,
                hash: entry.blob?,
            })
        })
        .collect();
    if slots.is_empty() {
        return None;
    }
    Some(RegionNode::new(slots).hash())
}

/// The region node hashes a commit names for `keys`, keyed by region.
///
/// A caller that holds a live file can compare its bytes against the image
/// cached under the hash returned here, proving the whole region unchanged
/// without decoding a single chunk (ADR-0029). One bulk read per tree
/// level, like the other tree walks: only the dimensions the keys name are
/// loaded. A key the commit's tree does not name - an unknown commit, a
/// region absent from the snapshot - simply has no entry.
pub async fn commit_region_hashes<M: Repository>(
    meta: &M,
    commit: CommitId,
    keys: &[RegionKey],
) -> Result<BTreeMap<RegionKey, RegionHash>, M::Error> {
    if keys.is_empty() {
        return Ok(BTreeMap::new());
    }
    let Some(record) = meta.lookup_commit(commit).await? else {
        return Ok(BTreeMap::new());
    };
    let root = meta.read_root_node(record.root).await?;
    let mut wanted: BTreeMap<i32, DimHash> = BTreeMap::new();
    for key in keys {
        if let Some(hash) = root.get(key.dim.raw()) {
            wanted.insert(key.dim.raw(), hash);
        }
    }
    let hashes: Vec<DimHash> = wanted.values().copied().collect();
    let dims: BTreeMap<i32, DimNode> = wanted
        .keys()
        .copied()
        .zip(meta.read_dim_nodes(&hashes).await?)
        .collect();
    let mut out = BTreeMap::new();
    for key in keys {
        if let Some(hash) = dims
            .get(&key.dim.raw())
            .and_then(|dim| dim.get(key.kind, key.rx, key.rz))
        {
            out.insert(*key, hash);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn domains_separate_equal_payloads() {
        let root = RootNode::default();
        let dim = DimNode::default();
        let region = RegionNode::default();
        assert_ne!(root.hash().as_bytes(), dim.hash().as_bytes());
        assert_ne!(dim.hash().as_bytes(), region.hash().as_bytes());
        assert_ne!(root.hash().as_bytes(), region.hash().as_bytes());
    }

    #[test]
    fn node_encoding_sorts_and_round_trips() {
        let region = RegionNode::new(vec![
            RegionEntry {
                cx: 1,
                cz: 1,
                hash: ChunkHash::new([2; 32]),
            },
            RegionEntry {
                cx: 0,
                cz: 1,
                hash: ChunkHash::new([1; 32]),
            },
        ]);
        let encoded = region.encode();
        assert_eq!(&encoded[..2], &[0, 1]);
        assert_eq!(RegionNode::decode(&encoded, region.hash()).unwrap(), region);

        let root = RootNode::new(vec![
            RootEntry {
                dim: 2,
                hash: DimHash::new([2; 32]),
            },
            RootEntry {
                dim: 1,
                hash: DimHash::new([1; 32]),
            },
        ]);
        assert_eq!(root.entries()[0].dim, 1);
        assert_eq!(RootNode::decode(&root.encode(), root.hash()).unwrap(), root);
    }

    #[test]
    fn decode_rejects_noncanonical_nodes() {
        let mut bytes = Vec::new();
        push_i32(&mut bytes, 2);
        bytes.extend_from_slice(DimHash::new([2; 32]).as_bytes());
        push_i32(&mut bytes, 1);
        bytes.extend_from_slice(DimHash::new([1; 32]).as_bytes());
        let hash = RootHash::new(tagged_hash(ROOT_DOMAIN, &bytes));
        assert_eq!(
            RootNode::decode(&bytes, hash),
            Err(TreeError::OutOfOrder {
                level: NodeLevel::Root
            })
        );

        let mut region = Vec::new();
        region.push(32);
        region.push(0);
        region.extend_from_slice(ChunkHash::new([1; 32]).as_bytes());
        let hash = RegionHash::new(tagged_hash(REGION_DOMAIN, &region));
        assert_eq!(
            RegionNode::decode(&region, hash),
            Err(TreeError::InvalidLocalCoord { cx: 32, cz: 0 })
        );
    }

    mod operations {
        use super::*;
        use crate::testing::{MemMeta, block_on};
        use sekai_util::{RefName, worktree::Head};

        const OVER: Dimension = Dimension::OVERWORLD;
        const NETHER: Dimension = Dimension::NETHER;
        const REGION: RegionKind = RegionKind::Region;

        fn coord(dim: Dimension, x: i32, z: i32) -> ChunkCoord {
            ChunkCoord::new(dim, REGION, x, z)
        }

        fn entry(dim: Dimension, x: i32, z: i32, byte: u8) -> CommitEntry {
            CommitEntry::new(coord(dim, x, z), Some(ChunkHash::new([byte; 32])))
        }

        const fn key(rx: i32, rz: i32) -> RegionKey {
            RegionKey::new(OVER, REGION, rx, rz)
        }

        const fn nether_key(rx: i32, rz: i32) -> RegionKey {
            RegionKey::new(NETHER, REGION, rx, rz)
        }

        #[test]
        fn scoped_update_only_reads_and_writes_changed_dimensions() {
            let mut meta = MemMeta::default();
            meta.with_head(Head::Branch(RefName::parse("main").unwrap()));
            let first = block_on(meta.apply_commit_incremental(
                1_000,
                &[],
                &[entry(OVER, 0, 0, 1), entry(NETHER, 0, 0, 2)],
            ))
            .unwrap()
            .id;
            let old_root = block_on(meta.lookup_commit(first)).unwrap().unwrap().root;
            let old_root_node = block_on(meta.read_root_node(old_root)).unwrap();
            let over_hash = old_root_node.get(OVER.raw()).unwrap();
            let region_nodes_before = meta.region_nodes.len();

            let (root, nodes) =
                block_on(build_update(&meta, &[first], &[entry(NETHER, 1, 0, 3)])).unwrap();
            assert_ne!(root, old_root);
            assert_eq!(nodes.region.len(), 1, "one changed region node");
            assert_eq!(nodes.dim.len(), 1, "one changed dimension node");
            let root_node = RootNode::decode(&nodes.root[&root], root).unwrap();
            assert_eq!(
                root_node.get(OVER.raw()),
                Some(over_hash),
                "the untouched dimension is reused by hash"
            );
            assert_ne!(
                root_node.get(NETHER.raw()),
                old_root_node.get(NETHER.raw()),
                "the changed dimension gets a new node"
            );
            assert_eq!(
                meta.region_nodes.len(),
                region_nodes_before,
                "build_update writes nothing to the store"
            );
        }

        #[test]
        fn an_unchanged_update_reuses_the_parent_root() {
            let mut meta = MemMeta::default();
            meta.with_head(Head::Branch(RefName::parse("main").unwrap()));
            let first =
                block_on(meta.apply_commit_incremental(1_000, &[], &[entry(OVER, 0, 0, 1)]))
                    .unwrap()
                    .id;
            let root = block_on(meta.lookup_commit(first)).unwrap().unwrap().root;
            let (next, nodes) =
                block_on(build_update(&meta, &[first], &[entry(OVER, 0, 0, 1)])).unwrap();
            assert_eq!(next, root);
            assert!(
                nodes.root.is_empty() && nodes.dim.is_empty() && nodes.region.is_empty(),
                "an unchanged tree writes no node"
            );
        }

        #[test]
        fn file_region_hash_is_the_canonical_node_of_the_chunks() {
            let entries = [entry(OVER, 1, 0, 2), entry(OVER, 0, 0, 1)];
            let expected = RegionNode::new(alloc::vec![
                RegionEntry {
                    cx: 0,
                    cz: 0,
                    hash: ChunkHash::new([1; 32]),
                },
                RegionEntry {
                    cx: 1,
                    cz: 0,
                    hash: ChunkHash::new([2; 32]),
                },
            ])
            .hash();
            assert_eq!(file_region_hash(&entries), Some(expected));
            assert_eq!(file_region_hash(&[]), None);
            // A tombstone names no chunk of the file.
            assert_eq!(
                file_region_hash(&[CommitEntry::new(coord(OVER, 0, 0), None)]),
                None
            );
        }

        #[test]
        fn commit_region_hashes_names_only_stored_regions() {
            let mut meta = MemMeta::default();
            meta.with_head(Head::Branch(RefName::parse("main").unwrap()));
            let entries = [
                entry(OVER, 0, 0, 1),
                entry(OVER, 1, 0, 2),
                entry(NETHER, 0, 0, 3),
            ];
            let id = block_on(meta.apply_commit_incremental(1_000, &[], &entries))
                .unwrap()
                .id;

            let keys = [key(0, 0), nether_key(0, 0), key(9, 9)];
            let hashes = block_on(commit_region_hashes(&meta, id, &keys)).unwrap();
            assert_eq!(
                hashes.get(&key(0, 0)),
                Some(&file_region_hash(&entries[..2]).unwrap())
            );
            assert_eq!(
                hashes.get(&nether_key(0, 0)),
                Some(&file_region_hash(&entries[2..]).unwrap())
            );
            assert!(!hashes.contains_key(&key(9, 9)));

            assert!(
                block_on(commit_region_hashes(&meta, id, &[]))
                    .unwrap()
                    .is_empty()
            );
            assert!(
                block_on(commit_region_hashes(&meta, CommitId([0xFF; 32]), &keys))
                    .unwrap()
                    .is_empty()
            );
        }
    }
}
