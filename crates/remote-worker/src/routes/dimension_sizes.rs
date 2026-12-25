//! Per-dimension storage usage for hosted repository snapshots.
//!
//! A repository's top page reads the active branch snapshot's dimension
//! entries and sums the captured chunk payload bytes behind each dimension.
//! Pushes cache region and dimension sizes in `region_tree_sizes` and
//! `dim_tree_sizes` (`migrations/0013_dimension_sizes.sql`), so a page view
//! reads only the root node and one row per dimension. Snapshots created
//! before the size tables existed fall back to a direct tree walk bounded by
//! `MAX_LEGACY_WALK_HASHES`; the walk caches the sizes it computes so later
//! views take the cheap path, and an oversized walk omits the storage list
//! instead of exhausting the request's D1 budget.

use std::collections::{BTreeMap, BTreeSet};

use sekai_storage::{DimNode, RegionNode, RootNode, TreeError};
use sekai_util::{CommitId, DimHash, Dimension, RegionHash, RootHash};
use serde::Deserialize;
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;
use worker::{D1Database, D1Type};

use crate::error::ApiError;

type Hash = [u8; 32];

/// Bound on bound parameters per D1 statement (kept below D1's limit).
const QUERY_BATCH: usize = 60;
/// Bound on statements per D1 batch call for listing lookups.
const STATEMENT_BATCH: usize = 32;
/// Bound on cached dimension-size statements issued for one listing. Larger
/// listings skip the remaining lookups and report zero for those repositories
/// instead of exceeding D1's per-invocation query budget.
const MAX_LISTING_SIZE_STATEMENTS: usize = 64;
/// Bound on `(history_id, hash)` pairs per cached size lookup (two bound
/// parameters per pair), letting one statement cover multiple histories.
const SIZE_QUERY_PAIRS: usize = QUERY_BATCH / 2;

/// Bound on hashes one legacy read fallback may walk across cached-size,
/// tree-node, and blob queries. A pre-migration snapshot with more entries
/// than this skips the optional storage list instead of spending the whole
/// Worker query budget on one page view.
const MAX_LEGACY_WALK_HASHES: usize = 2048;

/// Bound on D1 statements issued by legacy size fallbacks per request. A
/// repository listing shares one budget across every legacy history so
/// pre-migration repositories cannot collectively exhaust D1's per-invocation
/// query budget; histories reached after it is spent report zero.
const MAX_LEGACY_WALK_STATEMENTS: usize = 256;

/// Rows per multi-row size-cache insert (three bound parameters per row).
const SIZE_INSERT_ROWS: usize = QUERY_BATCH / 3;

/// Bound on statements per D1 batch while caching fallback sizes on read.
const SIZE_INSERT_STATEMENTS: usize = 32;

/// Active branch's commit for the repository addressed by (?1, ?2). The
/// snapshot root is joined directly so the page pays one query before
/// reading the cached dimension sizes.
const SELECT_ACTIVE_ROOT: &str = "\
SELECT r.history_id, rt.hash, rt.node
FROM repositories r
JOIN organizations o ON o.id = r.organization
JOIN refs f ON f.repository_id = r.id AND f.name = 'refs/heads/main'
JOIN commits c ON c.history_id = f.history_id AND c.commit_hash = f.commit_hash
JOIN root_tree rt ON rt.history_id = c.history_id AND rt.hash = c.root_hash
WHERE o.name = ?1 AND r.name = ?2";

/// One dimension's stored capacity in the active snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct DimensionSize {
    /// Canonical dimension label (`overworld`, `nether`, `end`, or the raw
    /// namespace code for a custom dimension).
    pub dimension: String,
    /// Distinct stored chunk payload bytes referenced by this dimension.
    pub bytes: u64,
}

impl DimensionSize {
    pub(crate) fn new(dimension: i32, bytes: u64) -> Self {
        Self {
            dimension: Dimension::new(dimension).to_string(),
            bytes,
        }
    }
}

#[derive(Deserialize)]
struct RootRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    history_id: Uuid,
    hash: Vec<u8>,
    node: Vec<u8>,
}

#[derive(Deserialize)]
struct SizeRow {
    hash: Vec<u8>,
    bytes: i64,
}

#[derive(Deserialize)]
struct NodeRow {
    hash: Vec<u8>,
    node: Vec<u8>,
}

#[derive(Deserialize)]
struct BlobSizeRow {
    hash: Vec<u8>,
    size: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreeKind {
    Region,
    Dim,
}

impl TreeKind {
    const fn node_table(self) -> &'static str {
        match self {
            Self::Region => "region_tree",
            Self::Dim => "dim_tree",
        }
    }

    const fn size_table(self) -> &'static str {
        match self {
            Self::Region => "region_tree_sizes",
            Self::Dim => "dim_tree_sizes",
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn log_error(message: &str) {
    worker::console_error!("{message}");
}

#[cfg(not(target_arch = "wasm32"))]
const fn log_error(_message: &str) {}

#[derive(Deserialize)]
struct HistorySizeRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    history_id: Uuid,
    hash: Vec<u8>,
    bytes: i64,
}

/// Active main snapshot root of one repository in a listing.
pub(crate) struct SnapshotRoot {
    pub history_id: Uuid,
    pub hash: Vec<u8>,
    pub node: Vec<u8>,
}

struct SizeQuery {
    pairs: Vec<(Uuid, Hash)>,
}

fn storage_error(detail: impl std::fmt::Display) -> ApiError {
    log_error(&format!("dimension size storage failed: {detail}"));
    ApiError {
        code: "storage_error",
        message: "repository storage failed".to_owned(),
    }
}

/// D1 numbers are JavaScript doubles, and `D1Type::Integer` narrows to i32;
/// bind size values through the full 53-bit integer range instead.
#[allow(clippy::cast_precision_loss)]
const fn d1_size_number(bytes: i64) -> D1Type<'static> {
    D1Type::Real(bytes as f64)
}

fn hash_from_vec(bytes: Vec<u8>) -> Result<Hash, ApiError> {
    bytes
        .try_into()
        .map_err(|_| storage_error("stored hash column is not 32 bytes"))
}

fn hex_hash(hash: Hash) -> String {
    CommitId(hash).to_string()
}

fn placeholders(count: usize) -> String {
    let mut sql = String::with_capacity(count.saturating_mul(2));
    for index in 0..count {
        if index > 0 {
            sql.push(',');
        }
        sql.push('?');
    }
    sql
}

/// Distinct blob hashes a canonical region node references.
pub(crate) fn region_blob_hashes(hash: Hash, node: &[u8]) -> Result<BTreeSet<Hash>, TreeError> {
    let decoded = RegionNode::decode(node, RegionHash::new(hash))?;
    Ok(decoded
        .entries()
        .iter()
        .map(|entry| *entry.hash.as_bytes())
        .collect())
}

/// Distinct region hashes a canonical dimension node references.
pub(crate) fn dim_region_hashes(hash: Hash, node: &[u8]) -> Result<BTreeSet<Hash>, TreeError> {
    let decoded = DimNode::decode(node, DimHash::new(hash))?;
    Ok(decoded
        .entries()
        .iter()
        .map(|entry| *entry.hash().as_bytes())
        .collect())
}

async fn query_rows<T: DeserializeOwned>(
    db: &D1Database,
    sql: &str,
    binds: &[D1Type<'_>],
) -> Result<Vec<T>, ApiError> {
    db.prepare(sql)
        .bind_refs(binds)
        .map_err(storage_error)?
        .all()
        .await
        .map_err(storage_error)?
        .results::<T>()
        .map_err(storage_error)
}

/// Run one history-scoped `IN (...)` query per hash batch.
async fn query_by_hashes<T: DeserializeOwned>(
    db: &D1Database,
    select: &str,
    history_id: &Uuid,
    hashes: &BTreeSet<Hash>,
) -> Result<Vec<T>, ApiError> {
    let mut rows = Vec::new();
    let all: Vec<Hash> = hashes.iter().copied().collect();
    for chunk in all.chunks(QUERY_BATCH) {
        let sql = format!("{select} AND hash IN ({})", placeholders(chunk.len()));
        let mut binds = Vec::with_capacity(chunk.len() + 1);
        binds.push(D1Type::Blob(history_id.as_bytes()));
        for hash in chunk {
            binds.push(D1Type::Blob(&hash[..]));
        }
        rows.extend(query_rows::<T>(db, &sql, &binds).await?);
    }
    Ok(rows)
}

fn parse_size_rows(rows: Vec<SizeRow>) -> Result<BTreeMap<Hash, u64>, ApiError> {
    let mut out = BTreeMap::new();
    for row in rows {
        let hash = hash_from_vec(row.hash)?;
        let bytes = u64::try_from(row.bytes)
            .map_err(|_| storage_error("stored dimension size is negative"))?;
        out.insert(hash, bytes);
    }
    Ok(out)
}

fn parse_node_rows(rows: Vec<NodeRow>) -> Result<BTreeMap<Hash, Vec<u8>>, ApiError> {
    let mut out = BTreeMap::new();
    for row in rows {
        out.insert(hash_from_vec(row.hash)?, row.node);
    }
    Ok(out)
}

fn parse_blob_size_rows(rows: Vec<BlobSizeRow>) -> Result<BTreeMap<Hash, u64>, ApiError> {
    let mut out = BTreeMap::new();
    for row in rows {
        let hash = hash_from_vec(row.hash)?;
        let size =
            u64::try_from(row.size).map_err(|_| storage_error("stored blob size is negative"))?;
        out.insert(hash, size);
    }
    Ok(out)
}

fn sum_referenced(
    hashes: &BTreeSet<Hash>,
    sizes: &BTreeMap<Hash, u64>,
    what: &str,
) -> Result<u64, ApiError> {
    let mut total = 0u64;
    for hash in hashes {
        let size = sizes
            .get(hash)
            .copied()
            .ok_or_else(|| storage_error(format!("missing {what} size for {}", hex_hash(*hash))))?;
        total = total
            .checked_add(size)
            .ok_or_else(|| storage_error("dimension size overflow"))?;
    }
    Ok(total)
}

/// Storage operations the dimension-size read path needs, kept behind a
/// small boundary so the fallback logic runs against native SQLite in tests
/// as well as the Workers D1 bridge.
trait DimensionStore {
    async fn active_root(
        &self,
        organization: &str,
        name: &str,
    ) -> Result<Option<RootRow>, ApiError>;

    async fn cached_sizes(
        &self,
        history_id: &Uuid,
        kind: TreeKind,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, u64>, ApiError>;

    async fn cached_dimension_sizes_batched(
        &self,
        needs: &BTreeMap<Uuid, BTreeSet<Hash>>,
    ) -> Result<BTreeMap<(Uuid, Hash), Option<u64>>, ApiError>;

    async fn nodes(
        &self,
        history_id: &Uuid,
        kind: TreeKind,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, Vec<u8>>, ApiError>;

    async fn blob_sizes(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, u64>, ApiError>;

    async fn cache_sizes(
        &self,
        history_id: &Uuid,
        kind: TreeKind,
        sizes: &BTreeMap<Hash, u64>,
    ) -> Result<(), ApiError>;
}

struct D1DimensionStore<'a> {
    db: &'a D1Database,
}

impl DimensionStore for D1DimensionStore<'_> {
    async fn active_root(
        &self,
        organization: &str,
        name: &str,
    ) -> Result<Option<RootRow>, ApiError> {
        self.db
            .prepare(SELECT_ACTIVE_ROOT)
            .bind_refs(&[D1Type::Text(organization), D1Type::Text(name)])
            .map_err(storage_error)?
            .first(None)
            .await
            .map_err(storage_error)
    }

    async fn cached_sizes(
        &self,
        history_id: &Uuid,
        kind: TreeKind,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, u64>, ApiError> {
        let select = format!(
            "SELECT hash, bytes FROM {} WHERE history_id = ?",
            kind.size_table()
        );
        let rows: Vec<SizeRow> = query_by_hashes(self.db, &select, history_id, hashes).await?;
        parse_size_rows(rows)
    }

    async fn cached_dimension_sizes_batched(
        &self,
        needs: &BTreeMap<Uuid, BTreeSet<Hash>>,
    ) -> Result<BTreeMap<(Uuid, Hash), Option<u64>>, ApiError> {
        load_cached_dimension_sizes_batched(self.db, needs).await
    }

    async fn nodes(
        &self,
        history_id: &Uuid,
        kind: TreeKind,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, Vec<u8>>, ApiError> {
        let select = format!(
            "SELECT hash, node FROM {} WHERE history_id = ?",
            kind.node_table()
        );
        let rows: Vec<NodeRow> = query_by_hashes(self.db, &select, history_id, hashes).await?;
        parse_node_rows(rows)
    }

    async fn blob_sizes(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, u64>, ApiError> {
        let select = "SELECT hash, length(payload) AS size FROM blobs WHERE history_id = ?";
        let rows: Vec<BlobSizeRow> = query_by_hashes(self.db, select, history_id, hashes).await?;
        parse_blob_size_rows(rows)
    }

    async fn cache_sizes(
        &self,
        history_id: &Uuid,
        kind: TreeKind,
        sizes: &BTreeMap<Hash, u64>,
    ) -> Result<(), ApiError> {
        if sizes.is_empty() {
            return Ok(());
        }
        let entries = sizes
            .iter()
            .map(|(hash, bytes)| {
                let bytes = i64::try_from(*bytes)
                    .map_err(|_| storage_error("dimension size overflows SQLite integer"))?;
                Ok((*hash, bytes))
            })
            .collect::<Result<Vec<_>, ApiError>>()?;
        let table = kind.size_table();
        let mut batch = Vec::with_capacity(SIZE_INSERT_STATEMENTS);
        for chunk in entries.chunks(SIZE_INSERT_ROWS) {
            let mut sql =
                format!("INSERT OR IGNORE INTO {table} (history_id, hash, bytes) VALUES ");
            for index in 0..chunk.len() {
                if index > 0 {
                    sql.push(',');
                }
                sql.push_str("(?, ?, ?)");
            }
            let mut binds = Vec::with_capacity(chunk.len() * 3);
            for (hash, bytes) in chunk {
                binds.push(D1Type::Blob(history_id.as_bytes()));
                binds.push(D1Type::Blob(&hash[..]));
                binds.push(d1_size_number(*bytes));
            }
            batch.push(
                self.db
                    .prepare(&sql)
                    .bind_refs(&binds)
                    .map_err(storage_error)?,
            );
            if batch.len() == SIZE_INSERT_STATEMENTS {
                self.db
                    .batch(std::mem::take(&mut batch))
                    .await
                    .map_err(storage_error)?;
            }
        }
        if !batch.is_empty() {
            self.db.batch(batch).await.map_err(storage_error)?;
        }
        Ok(())
    }
}

struct HashBudget {
    remaining: usize,
}

impl HashBudget {
    const fn new(limit: usize) -> Self {
        Self { remaining: limit }
    }

    const fn charge(&mut self, hashes: usize) -> bool {
        let Some(remaining) = self.remaining.checked_sub(hashes) else {
            return false;
        };
        self.remaining = remaining;
        true
    }
}

struct StatementBudget {
    remaining: usize,
}

impl StatementBudget {
    const fn new(limit: usize) -> Self {
        Self { remaining: limit }
    }

    const fn charge(&mut self, statements: usize) -> bool {
        let Some(remaining) = self.remaining.checked_sub(statements) else {
            return false;
        };
        self.remaining = remaining;
        true
    }
}

const fn query_statements(hashes: usize) -> usize {
    hashes.div_ceil(QUERY_BATCH)
}

const fn insert_statements(entries: usize) -> usize {
    entries.div_ceil(SIZE_INSERT_ROWS)
}

/// Cache computed sizes after a fallback walk. The cache is derived state and
/// the sizes are already in hand, so a failed or budget-skipped write only
/// means the next view recomputes them instead of failing this one.
async fn cache_fallback_sizes<S: DimensionStore>(
    store: &S,
    history_id: &Uuid,
    kind: TreeKind,
    sizes: &BTreeMap<Hash, u64>,
    statements: &mut StatementBudget,
) {
    if sizes.is_empty() {
        return;
    }
    if !statements.charge(insert_statements(sizes.len())) {
        log_error("dimension size cache write skipped: statement budget exhausted");
        return;
    }
    if let Err(err) = store.cache_sizes(history_id, kind, sizes).await {
        log_error(&format!(
            "dimension size cache write failed: {}",
            err.message
        ));
    }
}

async fn load_region_sizes<S: DimensionStore>(
    store: &S,
    history_id: &Uuid,
    hashes: &BTreeSet<Hash>,
    budget: &mut HashBudget,
    statements: &mut StatementBudget,
) -> Result<Option<BTreeMap<Hash, u64>>, ApiError> {
    if !budget.charge(hashes.len()) {
        return Ok(None);
    }
    if !statements.charge(query_statements(hashes.len())) {
        return Ok(None);
    }
    let mut sizes = store
        .cached_sizes(history_id, TreeKind::Region, hashes)
        .await?;
    let missing: BTreeSet<Hash> = hashes
        .iter()
        .filter(|hash| !sizes.contains_key(*hash))
        .copied()
        .collect();
    if missing.is_empty() {
        return Ok(Some(sizes));
    }
    if !budget.charge(missing.len()) {
        return Ok(None);
    }
    if !statements.charge(query_statements(missing.len())) {
        return Ok(None);
    }
    let nodes = store.nodes(history_id, TreeKind::Region, &missing).await?;
    let mut region_blobs = BTreeMap::new();
    let mut all_blobs = BTreeSet::new();
    for hash in &missing {
        let node = nodes.get(hash).ok_or_else(|| {
            storage_error(format!("region tree node {} is missing", hex_hash(*hash)))
        })?;
        let blobs = region_blob_hashes(*hash, node).map_err(|err| {
            storage_error(format!("region tree {} is invalid: {err}", hex_hash(*hash)))
        })?;
        all_blobs.extend(blobs.iter().copied());
        region_blobs.insert(*hash, blobs);
    }
    if !budget.charge(all_blobs.len()) {
        return Ok(None);
    }
    if !statements.charge(query_statements(all_blobs.len())) {
        return Ok(None);
    }
    let blob_sizes = store.blob_sizes(history_id, &all_blobs).await?;
    let mut computed = BTreeMap::new();
    for (hash, blobs) in region_blobs {
        let bytes = sum_referenced(&blobs, &blob_sizes, "blob")?;
        sizes.insert(hash, bytes);
        computed.insert(hash, bytes);
    }
    cache_fallback_sizes(store, history_id, TreeKind::Region, &computed, statements).await;
    Ok(Some(sizes))
}

async fn load_dimension_sizes<S: DimensionStore>(
    store: &S,
    history_id: &Uuid,
    hashes: &BTreeSet<Hash>,
) -> Result<Option<BTreeMap<Hash, u64>>, ApiError> {
    let mut budget = HashBudget::new(MAX_LEGACY_WALK_HASHES);
    let mut statements = StatementBudget::new(MAX_LEGACY_WALK_STATEMENTS);
    if !budget.charge(hashes.len()) {
        return Ok(None);
    }
    if !statements.charge(query_statements(hashes.len())) {
        return Ok(None);
    }
    let mut sizes = store
        .cached_sizes(history_id, TreeKind::Dim, hashes)
        .await?;
    let missing: BTreeSet<Hash> = hashes
        .iter()
        .filter(|hash| !sizes.contains_key(*hash))
        .copied()
        .collect();
    if missing.is_empty() {
        return Ok(Some(sizes));
    }
    let Some(computed) =
        load_uncached_dimension_sizes(store, history_id, &missing, &mut budget, &mut statements)
            .await?
    else {
        return Ok(None);
    };
    sizes.extend(computed);
    Ok(Some(sizes))
}

async fn load_uncached_dimension_sizes<S: DimensionStore>(
    store: &S,
    history_id: &Uuid,
    missing: &BTreeSet<Hash>,
    budget: &mut HashBudget,
    statements: &mut StatementBudget,
) -> Result<Option<BTreeMap<Hash, u64>>, ApiError> {
    if missing.is_empty() {
        return Ok(Some(BTreeMap::new()));
    }
    if !budget.charge(missing.len()) {
        return Ok(None);
    }
    if !statements.charge(query_statements(missing.len())) {
        return Ok(None);
    }
    let nodes = store.nodes(history_id, TreeKind::Dim, missing).await?;
    let mut dim_regions = BTreeMap::new();
    let mut all_regions = BTreeSet::new();
    for hash in missing {
        let node = nodes.get(hash).ok_or_else(|| {
            storage_error(format!("dim tree node {} is missing", hex_hash(*hash)))
        })?;
        let regions = dim_region_hashes(*hash, node).map_err(|err| {
            storage_error(format!("dim tree {} is invalid: {err}", hex_hash(*hash)))
        })?;
        all_regions.extend(regions.iter().copied());
        dim_regions.insert(*hash, regions);
    }
    let Some(region_sizes) =
        load_region_sizes(store, history_id, &all_regions, budget, statements).await?
    else {
        return Ok(None);
    };
    let mut computed = BTreeMap::new();
    for (hash, regions) in dim_regions {
        let bytes = sum_referenced(&regions, &region_sizes, "region")?;
        computed.insert(hash, bytes);
    }
    cache_fallback_sizes(store, history_id, TreeKind::Dim, &computed, statements).await;
    Ok(Some(computed))
}

fn size_query_sql(pair_count: usize) -> String {
    let mut pairs = String::with_capacity(pair_count.saturating_mul(6));
    for index in 0..pair_count {
        if index > 0 {
            pairs.push(',');
        }
        pairs.push_str("(?,?)");
    }
    format!(
        "SELECT history_id, hash, bytes FROM dim_tree_sizes \
         WHERE (history_id, hash) IN ({pairs})"
    )
}

/// Pack the needed `(history_id, hash)` pairs into bounded statements.
/// Returns whether pairs beyond `max_statements` were dropped.
fn plan_size_queries(
    needs: &BTreeMap<Uuid, BTreeSet<Hash>>,
    max_statements: usize,
) -> (Vec<SizeQuery>, bool) {
    let mut pairs = needs
        .iter()
        .flat_map(|(history_id, hashes)| hashes.iter().map(move |hash| (*history_id, *hash)));
    let mut queries = Vec::new();
    loop {
        let batch: Vec<(Uuid, Hash)> = pairs.by_ref().take(SIZE_QUERY_PAIRS).collect();
        if batch.is_empty() {
            return (queries, false);
        }
        if queries.len() == max_statements {
            return (queries, true);
        }
        queries.push(SizeQuery { pairs: batch });
    }
}

async fn load_cached_dimension_sizes_batched(
    db: &D1Database,
    needs: &BTreeMap<Uuid, BTreeSet<Hash>>,
) -> Result<BTreeMap<(Uuid, Hash), Option<u64>>, ApiError> {
    let (queries, truncated) = plan_size_queries(needs, MAX_LISTING_SIZE_STATEMENTS);
    if truncated {
        log_error("repository listing size lookup exceeds the statement cap");
    }
    // Requested pairs start as missing; pairs dropped by the statement cap
    // stay absent so they neither trigger the legacy walk nor produce a
    // partial total.
    let mut sizes = BTreeMap::new();
    for query in &queries {
        for pair in &query.pairs {
            sizes.insert(*pair, None);
        }
    }
    for group in queries.chunks(STATEMENT_BATCH) {
        let mut prepared = Vec::with_capacity(group.len());
        for query in group {
            let sql = size_query_sql(query.pairs.len());
            let mut binds = Vec::with_capacity(query.pairs.len() * 2);
            for (history_id, hash) in &query.pairs {
                binds.push(D1Type::Blob(history_id.as_bytes()));
                binds.push(D1Type::Blob(&hash[..]));
            }
            prepared.push(
                db.prepare(sql.as_str())
                    .bind_refs(&binds)
                    .map_err(storage_error)?,
            );
        }
        let results = db.batch(prepared).await.map_err(storage_error)?;
        for result in results {
            let rows: Vec<HistorySizeRow> = result.results().map_err(storage_error)?;
            for row in rows {
                let hash = hash_from_vec(row.hash)?;
                let bytes = u64::try_from(row.bytes)
                    .map_err(|_| storage_error("stored dimension size is negative"))?;
                sizes.insert((row.history_id, hash), Some(bytes));
            }
        }
    }
    Ok(sizes)
}

fn snapshot_root_hashes(snapshot: &SnapshotRoot) -> Result<Vec<Hash>, ApiError> {
    let root_hash = hash_from_vec(snapshot.hash.clone())?;
    let root = RootNode::decode(&snapshot.node, RootHash::new(root_hash)).map_err(|err| {
        storage_error(format!(
            "root tree {} is invalid: {err}",
            hex_hash(root_hash)
        ))
    })?;
    Ok(root
        .entries()
        .iter()
        .map(|entry| *entry.hash().as_bytes())
        .collect())
}

/// Total stored payload bytes of each listed repository's active main
/// snapshot, in the same order as `snapshots`. Cached dimension sizes are
/// fetched in batched D1 calls; legacy snapshots without cached rows fall
/// back per history under their own hash budget and a statement budget shared
/// across the listing. Unreadable snapshots and walks that exceed either
/// budget report zero instead of failing the whole listing.
async fn snapshot_totals_with_store_and_budget<S: DimensionStore>(
    store: &S,
    snapshots: &[SnapshotRoot],
    statements: &mut StatementBudget,
) -> Result<Vec<u64>, ApiError> {
    if snapshots.is_empty() {
        return Ok(Vec::new());
    }
    let mut snapshot_hashes: Vec<Vec<Hash>> = Vec::with_capacity(snapshots.len());
    let mut needs: BTreeMap<Uuid, BTreeSet<Hash>> = BTreeMap::new();
    for snapshot in snapshots {
        match snapshot_root_hashes(snapshot) {
            Ok(hashes) => {
                needs
                    .entry(snapshot.history_id)
                    .or_default()
                    .extend(hashes.iter().copied());
                snapshot_hashes.push(hashes);
            }
            Err(err) => {
                log_error(&format!(
                    "repository listing skipped unreadable snapshot {}: {}",
                    snapshot.history_id, err.message
                ));
                snapshot_hashes.push(Vec::new());
            }
        }
    }

    let mut sizes = store.cached_dimension_sizes_batched(&needs).await?;
    for (history_id, hashes) in &needs {
        let missing: BTreeSet<Hash> = hashes
            .iter()
            .filter(|hash| matches!(sizes.get(&(*history_id, **hash)), Some(None)))
            .copied()
            .collect();
        if missing.is_empty() {
            continue;
        }
        let mut budget = HashBudget::new(MAX_LEGACY_WALK_HASHES);
        match load_uncached_dimension_sizes(store, history_id, &missing, &mut budget, statements)
            .await
        {
            Ok(Some(extra)) => {
                for (hash, bytes) in extra {
                    sizes.insert((*history_id, hash), Some(bytes));
                }
            }
            Ok(None) => log_error("legacy snapshot exceeds the dimension size walk budget"),
            Err(err) => log_error(&format!(
                "legacy snapshot size walk failed for history {history_id}: {}",
                err.message
            )),
        }
    }

    let mut totals = Vec::with_capacity(snapshots.len());
    for (snapshot, hashes) in snapshots.iter().zip(&snapshot_hashes) {
        let mut total = 0u64;
        let mut complete = true;
        for hash in hashes {
            let Some(Some(bytes)) = sizes.get(&(snapshot.history_id, *hash)).copied() else {
                complete = false;
                break;
            };
            total = total
                .checked_add(bytes)
                .ok_or_else(|| storage_error("repository size overflow"))?;
        }
        totals.push(if complete { total } else { 0 });
    }
    Ok(totals)
}

async fn snapshot_totals_with_store<S: DimensionStore>(
    store: &S,
    snapshots: &[SnapshotRoot],
) -> Result<Vec<u64>, ApiError> {
    let mut statements = StatementBudget::new(MAX_LEGACY_WALK_STATEMENTS);
    snapshot_totals_with_store_and_budget(store, snapshots, &mut statements).await
}

/// Total stored payload bytes of each listed repository's active main
/// snapshot, in the same order as `snapshots`.
pub(crate) async fn snapshot_totals(
    db: &D1Database,
    snapshots: &[SnapshotRoot],
) -> Result<Vec<u64>, ApiError> {
    snapshot_totals_with_store(&D1DimensionStore { db }, snapshots).await
}

async fn load_repository_dimensions<S: DimensionStore>(
    store: &S,
    organization: &str,
    name: &str,
) -> Result<Vec<DimensionSize>, ApiError> {
    let Some(row) = store.active_root(organization, name).await? else {
        return Ok(Vec::new());
    };
    let root_hash = hash_from_vec(row.hash)?;
    let root = RootNode::decode(&row.node, RootHash::new(root_hash)).map_err(|err| {
        storage_error(format!(
            "root tree {} is invalid: {err}",
            hex_hash(root_hash)
        ))
    })?;
    let dim_hashes: BTreeSet<Hash> = root
        .entries()
        .iter()
        .map(|entry| *entry.hash().as_bytes())
        .collect();
    let Some(sizes) = load_dimension_sizes(store, &row.history_id, &dim_hashes).await? else {
        log_error("legacy snapshot exceeds the dimension size walk limit");
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(root.entries().len());
    for entry in root.entries() {
        let hash = *entry.hash().as_bytes();
        let bytes = sizes.get(&hash).copied().ok_or_else(|| {
            storage_error(format!("dimension size for {} is missing", hex_hash(hash)))
        })?;
        out.push(DimensionSize::new(entry.dim(), bytes));
    }
    Ok(out)
}

/// Stored payload bytes per dimension for the repository's active main
/// snapshot, in the root tree's canonical dimension order. A repository
/// without a main ref (no commits yet) answers an empty list.
pub(crate) async fn repository_dimensions(
    db: &D1Database,
    organization: &str,
    name: &str,
) -> Result<Vec<DimensionSize>, ApiError> {
    load_repository_dimensions(&D1DimensionStore { db }, organization, name).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::test_support;
    use sekai_util::{RegionKind, hash_bytes};
    use sqlx::Row;
    use sqlx::sqlite::SqlitePool;

    fn hash(byte: u8) -> Vec<u8> {
        vec![byte; 32]
    }

    fn hash32(byte: u8) -> Hash {
        [byte; 32]
    }

    fn indexed_hash(index: usize) -> Hash {
        let mut hash = [0u8; 32];
        hash[..8].copy_from_slice(&(index as u64).to_be_bytes());
        hash
    }

    fn tagged(tag: &[u8], bytes: &[u8]) -> Hash {
        hash_bytes(&[tag, bytes].concat())
    }

    fn root_node_bytes(entries: &[(i32, Hash)]) -> (Hash, Vec<u8>) {
        let mut sorted = entries.to_vec();
        sorted.sort_by_key(|(dimension, _)| *dimension);
        let mut bytes = Vec::with_capacity(sorted.len() * 36);
        for (dimension, dim_hash) in &sorted {
            bytes.extend_from_slice(&dimension.to_be_bytes());
            bytes.extend_from_slice(dim_hash);
        }
        (tagged(b"sekai-root-tree-v1\0", &bytes), bytes)
    }

    fn dim_node_bytes(entries: &[(RegionKind, i32, i32, Hash)]) -> (Hash, Vec<u8>) {
        let mut sorted = entries.to_vec();
        sorted.sort_by_key(|(kind, rx, rz, _)| (i32::from(kind.raw()), *rx, *rz));
        let mut bytes = Vec::with_capacity(sorted.len() * 44);
        for (kind, rx, rz, region_hash) in &sorted {
            bytes.extend_from_slice(&i32::from(kind.raw()).to_be_bytes());
            bytes.extend_from_slice(&rx.to_be_bytes());
            bytes.extend_from_slice(&rz.to_be_bytes());
            bytes.extend_from_slice(region_hash);
        }
        (tagged(b"sekai-dim-tree-v1\0", &bytes), bytes)
    }

    fn region_node_bytes(entries: &[(u8, u8, Hash)]) -> (Hash, Vec<u8>) {
        let mut sorted = entries.to_vec();
        sorted.sort_by_key(|&(cx, cz, _)| (cx, cz));
        let mut bytes = Vec::with_capacity(sorted.len() * 34);
        for (cx, cz, blob_hash) in &sorted {
            bytes.push(*cx);
            bytes.push(*cz);
            bytes.extend_from_slice(blob_hash);
        }
        (tagged(b"sekai-region-tree-v1\0", &bytes), bytes)
    }

    #[test]
    fn labels_known_and_custom_dimensions() {
        assert_eq!(
            DimensionSize::new(Dimension::OVERWORLD.raw(), 1024).dimension,
            "overworld"
        );
        assert_eq!(
            DimensionSize::new(Dimension::NETHER.raw(), 0).dimension,
            "nether"
        );
        assert_eq!(DimensionSize::new(Dimension::END.raw(), 5).dimension, "end");
        assert_eq!(DimensionSize::new(42, 7).dimension, "42");
        assert_eq!(
            serde_json::to_string(&DimensionSize::new(Dimension::OVERWORLD.raw(), 1024)).unwrap(),
            r#"{"dimension":"overworld","bytes":1024}"#
        );
    }

    async fn seed_snapshot_with_root(
        pool: &SqlitePool,
        org: &str,
        repo: &str,
        root_hash: Hash,
        root_node: &[u8],
    ) -> (Uuid, Uuid) {
        let organization = Uuid::now_v7();
        let history = Uuid::now_v7();
        let repository = Uuid::now_v7();
        test_support::seed_organization(pool, &organization, org).await;
        test_support::seed_history(pool, &history).await;
        test_support::seed_repository(pool, &organization, &repository, &history, repo).await;
        sqlx::query("INSERT INTO root_tree (history_id, hash, node) VALUES (?, ?, ?)")
            .bind(history.as_bytes().to_vec())
            .bind(root_hash.to_vec())
            .bind(root_node.to_vec())
            .execute(pool)
            .await
            .unwrap();
        let commit = hash(0x22);
        sqlx::query(
            "INSERT INTO commits (history_id, commit_hash, created_at_ms, root_hash)
             VALUES (?, ?, 1, ?)",
        )
        .bind(history.as_bytes().to_vec())
        .bind(&commit)
        .bind(root_hash.to_vec())
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
             VALUES (?, ?, 'refs/heads/main', ?, 1)",
        )
        .bind(repository.as_bytes().to_vec())
        .bind(history.as_bytes().to_vec())
        .bind(&commit)
        .execute(pool)
        .await
        .unwrap();
        (history, repository)
    }

    async fn seed_snapshot(pool: &SqlitePool, org: &str, repo: &str) -> (Uuid, Uuid) {
        seed_snapshot_with_root(pool, org, repo, hash32(0x11), &[1, 2, 3]).await
    }

    async fn insert_node(
        pool: &SqlitePool,
        table: &str,
        history: &Uuid,
        node_hash: Hash,
        node: &[u8],
    ) {
        let sql = format!("INSERT INTO {table} (history_id, hash, node) VALUES (?, ?, ?)");
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(history.as_bytes().to_vec())
            .bind(node_hash.to_vec())
            .bind(node.to_vec())
            .execute(pool)
            .await
            .unwrap();
    }

    async fn insert_blob(pool: &SqlitePool, history: &Uuid, blob_hash: Hash, payload: &[u8]) {
        sqlx::query("INSERT INTO blobs (history_id, hash, payload) VALUES (?, ?, ?)")
            .bind(history.as_bytes().to_vec())
            .bind(blob_hash.to_vec())
            .bind(payload.to_vec())
            .execute(pool)
            .await
            .unwrap();
    }

    async fn insert_size_row(
        pool: &SqlitePool,
        table: &str,
        history: &Uuid,
        node_hash: Hash,
        bytes: i64,
    ) {
        let sql = format!("INSERT INTO {table} (history_id, hash, bytes) VALUES (?, ?, ?)");
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(history.as_bytes().to_vec())
            .bind(node_hash.to_vec())
            .bind(bytes)
            .execute(pool)
            .await
            .unwrap();
    }

    async fn size_rows(pool: &SqlitePool, table: &str, history: &Uuid) -> BTreeMap<Hash, u64> {
        let sql = format!("SELECT hash, bytes FROM {table} WHERE history_id = ?");
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(history.as_bytes().to_vec())
            .fetch_all(pool)
            .await
            .unwrap();
        rows.into_iter()
            .map(|row| {
                let raw: Vec<u8> = row.try_get("hash").unwrap();
                let hash: Hash = raw.try_into().unwrap();
                let bytes = u64::try_from(row.try_get::<i64, _>("bytes").unwrap()).unwrap();
                (hash, bytes)
            })
            .collect()
    }

    fn sqlite_error(detail: impl std::fmt::Display) -> ApiError {
        ApiError {
            code: "storage_error",
            message: detail.to_string(),
        }
    }

    struct SqliteDimensionStore<'a> {
        pool: &'a SqlitePool,
    }

    impl DimensionStore for SqliteDimensionStore<'_> {
        async fn active_root(
            &self,
            organization: &str,
            name: &str,
        ) -> Result<Option<RootRow>, ApiError> {
            let row = sqlx::query(SELECT_ACTIVE_ROOT)
                .bind(organization)
                .bind(name)
                .fetch_optional(self.pool)
                .await
                .map_err(sqlite_error)?;
            let Some(row) = row else {
                return Ok(None);
            };
            let history: Vec<u8> = row.try_get("history_id").map_err(sqlite_error)?;
            let history_id = Uuid::from_slice(&history).map_err(sqlite_error)?;
            Ok(Some(RootRow {
                history_id,
                hash: row.try_get("hash").map_err(sqlite_error)?,
                node: row.try_get("node").map_err(sqlite_error)?,
            }))
        }

        async fn cached_sizes(
            &self,
            history_id: &Uuid,
            kind: TreeKind,
            hashes: &BTreeSet<Hash>,
        ) -> Result<BTreeMap<Hash, u64>, ApiError> {
            if hashes.is_empty() {
                return Ok(BTreeMap::new());
            }
            let placeholders = placeholders(hashes.len());
            let sql = format!(
                "SELECT hash, bytes FROM {} WHERE history_id = ? AND hash IN ({placeholders})",
                kind.size_table()
            );
            let mut query =
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(history_id.as_bytes().to_vec());
            for hash in hashes {
                query = query.bind(hash.to_vec());
            }
            let rows = query.fetch_all(self.pool).await.map_err(sqlite_error)?;
            let mut out = BTreeMap::new();
            for row in rows {
                let raw: Vec<u8> = row.try_get("hash").map_err(sqlite_error)?;
                let hash: Hash = raw
                    .try_into()
                    .map_err(|_| sqlite_error("stored hash is not 32 bytes"))?;
                let bytes = u64::try_from(row.try_get::<i64, _>("bytes").map_err(sqlite_error)?)
                    .map_err(sqlite_error)?;
                out.insert(hash, bytes);
            }
            Ok(out)
        }

        async fn cached_dimension_sizes_batched(
            &self,
            needs: &BTreeMap<Uuid, BTreeSet<Hash>>,
        ) -> Result<BTreeMap<(Uuid, Hash), Option<u64>>, ApiError> {
            let (queries, _) = plan_size_queries(needs, MAX_LISTING_SIZE_STATEMENTS);
            let mut out = BTreeMap::new();
            for query in &queries {
                for pair in &query.pairs {
                    out.insert(*pair, None);
                }
            }
            for query in queries {
                let sql = size_query_sql(query.pairs.len());
                let mut statement = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
                for (history_id, hash) in &query.pairs {
                    statement = statement
                        .bind(history_id.as_bytes().to_vec())
                        .bind(hash.to_vec());
                }
                let rows = statement.fetch_all(self.pool).await.map_err(sqlite_error)?;
                for row in rows {
                    let history_raw: Vec<u8> = row.try_get("history_id").map_err(sqlite_error)?;
                    let history_id = Uuid::from_slice(&history_raw).map_err(sqlite_error)?;
                    let hash_raw: Vec<u8> = row.try_get("hash").map_err(sqlite_error)?;
                    let hash: Hash = hash_raw
                        .try_into()
                        .map_err(|_| sqlite_error("stored hash is not 32 bytes"))?;
                    let bytes =
                        u64::try_from(row.try_get::<i64, _>("bytes").map_err(sqlite_error)?)
                            .map_err(sqlite_error)?;
                    out.insert((history_id, hash), Some(bytes));
                }
            }
            Ok(out)
        }

        async fn nodes(
            &self,
            history_id: &Uuid,
            kind: TreeKind,
            hashes: &BTreeSet<Hash>,
        ) -> Result<BTreeMap<Hash, Vec<u8>>, ApiError> {
            if hashes.is_empty() {
                return Ok(BTreeMap::new());
            }
            let placeholders = placeholders(hashes.len());
            let sql = format!(
                "SELECT hash, node FROM {} WHERE history_id = ? AND hash IN ({placeholders})",
                kind.node_table()
            );
            let mut query =
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(history_id.as_bytes().to_vec());
            for hash in hashes {
                query = query.bind(hash.to_vec());
            }
            let rows = query.fetch_all(self.pool).await.map_err(sqlite_error)?;
            let mut out = BTreeMap::new();
            for row in rows {
                let raw: Vec<u8> = row.try_get("hash").map_err(sqlite_error)?;
                let hash: Hash = raw
                    .try_into()
                    .map_err(|_| sqlite_error("stored hash is not 32 bytes"))?;
                out.insert(hash, row.try_get("node").map_err(sqlite_error)?);
            }
            Ok(out)
        }

        async fn blob_sizes(
            &self,
            history_id: &Uuid,
            hashes: &BTreeSet<Hash>,
        ) -> Result<BTreeMap<Hash, u64>, ApiError> {
            if hashes.is_empty() {
                return Ok(BTreeMap::new());
            }
            let placeholders = placeholders(hashes.len());
            let sql = format!(
                "SELECT hash, length(payload) AS size FROM blobs \
                 WHERE history_id = ? AND hash IN ({placeholders})"
            );
            let mut query =
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).bind(history_id.as_bytes().to_vec());
            for hash in hashes {
                query = query.bind(hash.to_vec());
            }
            let rows = query.fetch_all(self.pool).await.map_err(sqlite_error)?;
            let mut out = BTreeMap::new();
            for row in rows {
                let raw: Vec<u8> = row.try_get("hash").map_err(sqlite_error)?;
                let hash: Hash = raw
                    .try_into()
                    .map_err(|_| sqlite_error("stored hash is not 32 bytes"))?;
                let size = u64::try_from(row.try_get::<i64, _>("size").map_err(sqlite_error)?)
                    .map_err(sqlite_error)?;
                out.insert(hash, size);
            }
            Ok(out)
        }

        async fn cache_sizes(
            &self,
            history_id: &Uuid,
            kind: TreeKind,
            sizes: &BTreeMap<Hash, u64>,
        ) -> Result<(), ApiError> {
            let sql = format!(
                "INSERT OR IGNORE INTO {} (history_id, hash, bytes) VALUES (?, ?, ?)",
                kind.size_table()
            );
            for (hash, bytes) in sizes {
                let bytes = i64::try_from(*bytes).map_err(sqlite_error)?;
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(history_id.as_bytes().to_vec())
                    .bind(hash.to_vec())
                    .bind(bytes)
                    .execute(self.pool)
                    .await
                    .map_err(sqlite_error)?;
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn active_root_query_reads_the_main_snapshot() {
        let pool = test_support::pool().await;
        let (history, _repository) = seed_snapshot(&pool, "my-org", "my-repo").await;
        let row = sqlx::query(SELECT_ACTIVE_ROOT)
            .bind("my-org")
            .bind("my-repo")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            row.try_get::<Vec<u8>, _>("history_id").unwrap(),
            history.as_bytes().to_vec()
        );
        assert_eq!(row.try_get::<Vec<u8>, _>("hash").unwrap(), hash(0x11));
        assert_eq!(row.try_get::<Vec<u8>, _>("node").unwrap(), vec![1u8, 2, 3]);

        let missing = sqlx::query(SELECT_ACTIVE_ROOT)
            .bind("my-org")
            .bind("missing")
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert!(missing.is_none());
    }

    #[tokio::test]
    async fn active_root_query_requires_a_main_ref() {
        let pool = test_support::pool().await;
        let (_, repository) = seed_snapshot(&pool, "my-org", "my-repo").await;
        sqlx::query("UPDATE refs SET name = 'refs/tags/v1' WHERE repository_id = ?")
            .bind(repository.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        let row = sqlx::query(SELECT_ACTIVE_ROOT)
            .bind("my-org")
            .bind("my-repo")
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert!(row.is_none());
    }

    #[tokio::test]
    async fn repository_dimensions_reads_cached_sizes_without_tree_nodes() {
        let pool = test_support::pool().await;
        let overworld_dim = hash32(0x31);
        let nether_dim = hash32(0x32);
        let (root_hash, root_bytes) = root_node_bytes(&[
            (Dimension::OVERWORLD.raw(), overworld_dim),
            (Dimension::NETHER.raw(), nether_dim),
        ]);
        let (history, _) =
            seed_snapshot_with_root(&pool, "my-org", "my-repo", root_hash, &root_bytes).await;
        insert_node(&pool, "dim_tree", &history, overworld_dim, &[0u8; 44]).await;
        insert_node(&pool, "dim_tree", &history, nether_dim, &[0u8; 44]).await;
        insert_size_row(&pool, "dim_tree_sizes", &history, overworld_dim, 4096).await;
        insert_size_row(&pool, "dim_tree_sizes", &history, nether_dim, 512).await;

        let store = SqliteDimensionStore { pool: &pool };
        let dimensions = load_repository_dimensions(&store, "my-org", "my-repo")
            .await
            .unwrap();
        assert_eq!(
            dimensions,
            vec![
                DimensionSize::new(Dimension::OVERWORLD.raw(), 4096),
                DimensionSize::new(Dimension::NETHER.raw(), 512),
            ]
        );
    }

    #[tokio::test]
    async fn repository_dimensions_walks_and_caches_legacy_sizes() {
        let pool = test_support::pool().await;
        let blob_a = hash32(0xa1);
        let blob_b = hash32(0xb2);
        let (region_a, region_a_node) =
            region_node_bytes(&[(0, 0, blob_a), (1, 0, blob_a), (2, 0, blob_b)]);
        let (region_b, region_b_node) = region_node_bytes(&[(0, 0, blob_a)]);
        let (overworld_dim, overworld_node) = dim_node_bytes(&[
            (RegionKind::Region, 0, 0, region_a),
            (RegionKind::Region, 1, 0, region_a),
            (RegionKind::Poi, 0, 0, region_b),
        ]);
        let (nether_dim, nether_node) = dim_node_bytes(&[(RegionKind::Region, 0, 0, region_b)]);
        let (root_hash, root_bytes) = root_node_bytes(&[
            (Dimension::OVERWORLD.raw(), overworld_dim),
            (Dimension::NETHER.raw(), nether_dim),
        ]);
        let (history, _) =
            seed_snapshot_with_root(&pool, "my-org", "my-repo", root_hash, &root_bytes).await;
        insert_node(&pool, "dim_tree", &history, overworld_dim, &overworld_node).await;
        insert_node(&pool, "dim_tree", &history, nether_dim, &nether_node).await;
        insert_node(&pool, "region_tree", &history, region_a, &region_a_node).await;
        insert_node(&pool, "region_tree", &history, region_b, &region_b_node).await;
        insert_blob(&pool, &history, blob_a, &[1u8; 10]).await;
        insert_blob(&pool, &history, blob_b, &[2u8; 5]).await;

        let store = SqliteDimensionStore { pool: &pool };
        let dimensions = load_repository_dimensions(&store, "my-org", "my-repo")
            .await
            .unwrap();
        assert_eq!(
            dimensions,
            vec![
                DimensionSize::new(Dimension::OVERWORLD.raw(), 25),
                DimensionSize::new(Dimension::NETHER.raw(), 10),
            ]
        );
        let region_sizes = size_rows(&pool, "region_tree_sizes", &history).await;
        assert_eq!(region_sizes.get(&region_a), Some(&15));
        assert_eq!(region_sizes.get(&region_b), Some(&10));
        let dim_sizes = size_rows(&pool, "dim_tree_sizes", &history).await;
        assert_eq!(dim_sizes.get(&overworld_dim), Some(&25));
        assert_eq!(dim_sizes.get(&nether_dim), Some(&10));

        let cached = load_repository_dimensions(&store, "my-org", "my-repo")
            .await
            .unwrap();
        assert_eq!(cached, dimensions);
    }

    #[tokio::test]
    async fn repository_dimensions_reports_missing_and_invalid_tree_nodes() {
        let pool = test_support::pool().await;
        let dim_hash = hash32(0x41);
        let (root_hash, root_bytes) = root_node_bytes(&[(Dimension::OVERWORLD.raw(), dim_hash)]);
        let (history, _) =
            seed_snapshot_with_root(&pool, "my-org", "my-repo", root_hash, &root_bytes).await;
        let store = SqliteDimensionStore { pool: &pool };

        let missing = load_repository_dimensions(&store, "my-org", "my-repo")
            .await
            .unwrap_err();
        assert_eq!(missing.code, "storage_error");

        insert_node(&pool, "dim_tree", &history, dim_hash, &[0u8; 44]).await;
        let invalid = load_repository_dimensions(&store, "my-org", "my-repo")
            .await
            .unwrap_err();
        assert_eq!(invalid.code, "storage_error");
    }

    #[tokio::test]
    async fn repository_dimensions_skips_oversized_legacy_walks() {
        let pool = test_support::pool().await;
        let entries: Vec<(RegionKind, i32, i32, Hash)> = (0..=MAX_LEGACY_WALK_HASHES)
            .map(|index| {
                (
                    RegionKind::Region,
                    i32::try_from(index).unwrap(),
                    0,
                    indexed_hash(index),
                )
            })
            .collect();
        let (dim_hash, dim_bytes) = dim_node_bytes(&entries);
        let (root_hash, root_bytes) = root_node_bytes(&[(Dimension::OVERWORLD.raw(), dim_hash)]);
        let (history, _) =
            seed_snapshot_with_root(&pool, "my-org", "my-repo", root_hash, &root_bytes).await;
        insert_node(&pool, "dim_tree", &history, dim_hash, &dim_bytes).await;

        let store = SqliteDimensionStore { pool: &pool };
        let dimensions = load_repository_dimensions(&store, "my-org", "my-repo")
            .await
            .unwrap();
        assert_eq!(dimensions, Vec::new());
        assert!(
            size_rows(&pool, "region_tree_sizes", &history)
                .await
                .is_empty()
        );
        assert!(
            size_rows(&pool, "dim_tree_sizes", &history)
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn snapshot_totals_reads_cached_sizes_in_listing_order() {
        let pool = test_support::pool().await;
        let history_a = Uuid::from_u128(1);
        let history_b = Uuid::from_u128(2);
        let dim_a = hash32(0x51);
        let dim_b1 = hash32(0x52);
        let dim_b2 = hash32(0x53);
        let (root_a_hash, root_a) = root_node_bytes(&[(Dimension::OVERWORLD.raw(), dim_a)]);
        let (root_b_hash, root_b) = root_node_bytes(&[
            (Dimension::OVERWORLD.raw(), dim_b1),
            (Dimension::NETHER.raw(), dim_b2),
        ]);

        for (history, dims) in [
            (history_a, vec![(dim_a, 4096)]),
            (history_b, vec![(dim_b1, 512), (dim_b2, 128)]),
        ] {
            test_support::seed_history(&pool, &history).await;
            for (dim, bytes) in dims {
                insert_node(&pool, "dim_tree", &history, dim, &[0u8; 44]).await;
                insert_size_row(&pool, "dim_tree_sizes", &history, dim, bytes).await;
            }
        }
        let snapshots = [
            SnapshotRoot {
                history_id: history_b,
                hash: root_b_hash.to_vec(),
                node: root_b,
            },
            SnapshotRoot {
                history_id: history_a,
                hash: root_a_hash.to_vec(),
                node: root_a,
            },
        ];
        let store = SqliteDimensionStore { pool: &pool };
        let totals = snapshot_totals_with_store(&store, &snapshots)
            .await
            .unwrap();
        assert_eq!(totals, vec![640, 4096]);
    }

    #[tokio::test]
    async fn snapshot_totals_walks_and_caches_legacy_sizes() {
        let pool = test_support::pool().await;
        let history = Uuid::from_u128(3);
        let blob = hash32(0xa1);
        let (region, region_node) = region_node_bytes(&[(0, 0, blob)]);
        let (dim, dim_node) = dim_node_bytes(&[(RegionKind::Region, 0, 0, region)]);
        let (root_hash, root_bytes) = root_node_bytes(&[(Dimension::OVERWORLD.raw(), dim)]);
        test_support::seed_history(&pool, &history).await;
        insert_node(&pool, "dim_tree", &history, dim, &dim_node).await;
        insert_node(&pool, "region_tree", &history, region, &region_node).await;
        insert_blob(&pool, &history, blob, &[1u8; 10]).await;

        let snapshots = [SnapshotRoot {
            history_id: history,
            hash: root_hash.to_vec(),
            node: root_bytes,
        }];
        let store = SqliteDimensionStore { pool: &pool };
        let totals = snapshot_totals_with_store(&store, &snapshots)
            .await
            .unwrap();
        assert_eq!(totals, vec![10]);
        assert_eq!(
            size_rows(&pool, "dim_tree_sizes", &history).await.get(&dim),
            Some(&10)
        );
        assert_eq!(
            size_rows(&pool, "region_tree_sizes", &history)
                .await
                .get(&region),
            Some(&10)
        );
    }

    #[tokio::test]
    async fn snapshot_totals_isolates_legacy_walk_budgets_per_history() {
        let pool = test_support::pool().await;
        let oversized_history = Uuid::from_u128(10);
        let valid_history = Uuid::from_u128(20);

        // This snapshot charges the walk budget twice for its 1023 region
        // hashes, then fails on the missing region nodes.
        let entries: Vec<(RegionKind, i32, i32, Hash)> = (0..1023)
            .map(|index| {
                (
                    RegionKind::Region,
                    i32::try_from(index).unwrap(),
                    0,
                    indexed_hash(index),
                )
            })
            .collect();
        let (oversized_dim, oversized_dim_node) = dim_node_bytes(&entries);
        let (oversized_root_hash, oversized_root) =
            root_node_bytes(&[(Dimension::OVERWORLD.raw(), oversized_dim)]);
        test_support::seed_history(&pool, &oversized_history).await;
        insert_node(
            &pool,
            "dim_tree",
            &oversized_history,
            oversized_dim,
            &oversized_dim_node,
        )
        .await;

        let valid_blob = hash32(0xb2);
        let mut valid_regions = Vec::with_capacity(100);
        test_support::seed_history(&pool, &valid_history).await;
        for index in 0..100 {
            let cx = u8::try_from(index % 32).unwrap();
            let cz = u8::try_from(index / 32).unwrap();
            let (region, region_node) = region_node_bytes(&[(cx, cz, valid_blob)]);
            insert_node(&pool, "region_tree", &valid_history, region, &region_node).await;
            valid_regions.push(region);
        }
        let (valid_dim, valid_dim_node) = dim_node_bytes(
            &valid_regions
                .iter()
                .enumerate()
                .map(|(index, region)| {
                    (
                        RegionKind::Region,
                        i32::try_from(index).unwrap(),
                        0,
                        *region,
                    )
                })
                .collect::<Vec<_>>(),
        );
        let (valid_root_hash, valid_root) =
            root_node_bytes(&[(Dimension::OVERWORLD.raw(), valid_dim)]);
        insert_node(
            &pool,
            "dim_tree",
            &valid_history,
            valid_dim,
            &valid_dim_node,
        )
        .await;
        insert_blob(&pool, &valid_history, valid_blob, &[2u8; 7]).await;

        let snapshots = [
            SnapshotRoot {
                history_id: oversized_history,
                hash: oversized_root_hash.to_vec(),
                node: oversized_root,
            },
            SnapshotRoot {
                history_id: valid_history,
                hash: valid_root_hash.to_vec(),
                node: valid_root,
            },
        ];
        let store = SqliteDimensionStore { pool: &pool };
        let totals = snapshot_totals_with_store(&store, &snapshots)
            .await
            .unwrap();
        assert_eq!(totals, vec![0, 700]);
    }

    #[tokio::test]
    async fn snapshot_totals_shares_legacy_statement_budget_across_histories() {
        let pool = test_support::pool().await;
        let history_a = Uuid::from_u128(40);
        let history_b = Uuid::from_u128(41);
        let mut snapshots = Vec::new();
        for (history, byte) in [(history_a, 0xc1u8), (history_b, 0xc2u8)] {
            let blob = hash32(byte);
            let (region, region_bytes) = region_node_bytes(&[(0, 0, blob)]);
            let (dim, dim_bytes) = dim_node_bytes(&[(RegionKind::Region, 0, 0, region)]);
            let (root_hash, root_bytes) = root_node_bytes(&[(Dimension::OVERWORLD.raw(), dim)]);
            test_support::seed_history(&pool, &history).await;
            insert_node(&pool, "dim_tree", &history, dim, &dim_bytes).await;
            insert_node(&pool, "region_tree", &history, region, &region_bytes).await;
            insert_blob(&pool, &history, blob, &[byte; 10]).await;
            snapshots.push(SnapshotRoot {
                history_id: history,
                hash: root_hash.to_vec(),
                node: root_bytes,
            });
        }

        // Six statements per one-region legacy walk; the shared budget lets
        // the first history finish and leaves too little for the second.
        let store = SqliteDimensionStore { pool: &pool };
        let mut statements = StatementBudget::new(8);
        let totals = snapshot_totals_with_store_and_budget(&store, &snapshots, &mut statements)
            .await
            .unwrap();
        assert_eq!(totals, vec![10, 0]);
        assert_eq!(
            size_rows(&pool, "dim_tree_sizes", &history_a).await.len(),
            1
        );
        assert!(
            size_rows(&pool, "dim_tree_sizes", &history_b)
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn snapshot_totals_reports_zero_for_unreadable_snapshots() {
        let pool = test_support::pool().await;
        let invalid_root = SnapshotRoot {
            history_id: Uuid::from_u128(30),
            hash: vec![0u8; 32],
            node: vec![1, 2, 3],
        };

        let missing_node_history = Uuid::from_u128(31);
        let missing_dim = hash32(0x61);
        let (missing_root_hash, missing_root) =
            root_node_bytes(&[(Dimension::OVERWORLD.raw(), missing_dim)]);
        test_support::seed_history(&pool, &missing_node_history).await;
        let missing_node_snapshot = SnapshotRoot {
            history_id: missing_node_history,
            hash: missing_root_hash.to_vec(),
            node: missing_root,
        };

        let valid_history = Uuid::from_u128(32);
        let valid_dim = hash32(0x62);
        let (valid_root_hash, valid_root) =
            root_node_bytes(&[(Dimension::OVERWORLD.raw(), valid_dim)]);
        test_support::seed_history(&pool, &valid_history).await;
        insert_node(&pool, "dim_tree", &valid_history, valid_dim, &[0u8; 44]).await;
        insert_size_row(&pool, "dim_tree_sizes", &valid_history, valid_dim, 2048).await;
        let valid_snapshot = SnapshotRoot {
            history_id: valid_history,
            hash: valid_root_hash.to_vec(),
            node: valid_root,
        };

        let snapshots = [invalid_root, missing_node_snapshot, valid_snapshot];
        let store = SqliteDimensionStore { pool: &pool };
        let totals = snapshot_totals_with_store(&store, &snapshots)
            .await
            .unwrap();
        assert_eq!(totals, vec![0, 0, 2048]);
    }

    #[test]
    fn plans_size_queries_across_histories_with_statement_cap() {
        let history_a = Uuid::from_u128(1);
        let history_b = Uuid::from_u128(2);
        let mut needs = BTreeMap::new();
        needs.insert(
            history_a,
            (0..31).map(indexed_hash).collect::<BTreeSet<Hash>>(),
        );
        needs.insert(
            history_b,
            (100..105).map(indexed_hash).collect::<BTreeSet<Hash>>(),
        );

        let (queries, truncated) = plan_size_queries(&needs, MAX_LISTING_SIZE_STATEMENTS);
        assert!(!truncated);
        assert_eq!(queries.len(), 2);
        assert_eq!(queries[0].pairs.len(), SIZE_QUERY_PAIRS);
        assert_eq!(queries[1].pairs.len(), 6);
        let mut pairs: Vec<(Uuid, Hash)> = queries
            .iter()
            .flat_map(|query| query.pairs.iter().copied())
            .collect();
        pairs.sort_unstable();
        let mut expected: Vec<(Uuid, Hash)> = needs
            .iter()
            .flat_map(|(history_id, hashes)| hashes.iter().map(move |hash| (*history_id, *hash)))
            .collect();
        expected.sort_unstable();
        assert_eq!(pairs, expected);

        let (queries, truncated) = plan_size_queries(&needs, 1);
        assert!(truncated);
        assert_eq!(queries.len(), 1);
        assert_eq!(queries[0].pairs.len(), SIZE_QUERY_PAIRS);

        let (queries, truncated) = plan_size_queries(&needs, 0);
        assert!(truncated);
        assert!(queries.is_empty());
    }
}
