//! Per-dimension storage usage for hosted repository snapshots.
//!
//! A repository's top page reads the active branch snapshot's dimension
//! entries and sums the captured chunk payload bytes behind each dimension.
//! Pushes cache region and dimension sizes in `region_tree_sizes` and
//! `dim_tree_sizes` (`migrations/0013_dimension_sizes.sql`), so a page view
//! reads only the root node and one row per dimension. Snapshots created
//! before the size tables existed fall back to a direct tree walk.

use std::collections::{BTreeMap, BTreeSet};

use sekai_storage::{DimNode, RegionNode, RootNode, TreeError};
use sekai_util::{CommitId, DimHash, Dimension, RegionHash, RootHash};
use serde::Deserialize;
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;
use worker::{D1Database, D1Type, console_error};

use crate::error::ApiError;

type Hash = [u8; 32];

/// Bound on bound parameters per D1 statement (kept below D1's limit).
const QUERY_BATCH: usize = 60;
/// Bound on statements per D1 batch call for listing lookups.
const STATEMENT_BATCH: usize = 32;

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
    history_id: Uuid,
    hashes: Vec<Hash>,
}

fn storage_error(detail: impl std::fmt::Display) -> ApiError {
    console_error!("dimension size storage failed: {detail}");
    ApiError {
        code: "storage_error",
        message: "repository storage failed".to_owned(),
    }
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

async fn load_cached_sizes(
    db: &D1Database,
    history_id: &Uuid,
    table: &str,
    hashes: &BTreeSet<Hash>,
) -> Result<BTreeMap<Hash, u64>, ApiError> {
    let select = format!("SELECT hash, bytes FROM {table} WHERE history_id = ?");
    let rows: Vec<SizeRow> = query_by_hashes(db, &select, history_id, hashes).await?;
    let mut out = BTreeMap::new();
    for row in rows {
        let hash = hash_from_vec(row.hash)?;
        let bytes = u64::try_from(row.bytes)
            .map_err(|_| storage_error("stored dimension size is negative"))?;
        out.insert(hash, bytes);
    }
    Ok(out)
}

async fn load_nodes(
    db: &D1Database,
    history_id: &Uuid,
    table: &str,
    hashes: &BTreeSet<Hash>,
) -> Result<BTreeMap<Hash, Vec<u8>>, ApiError> {
    let select = format!("SELECT hash, node FROM {table} WHERE history_id = ?");
    let rows: Vec<NodeRow> = query_by_hashes(db, &select, history_id, hashes).await?;
    let mut out = BTreeMap::new();
    for row in rows {
        out.insert(hash_from_vec(row.hash)?, row.node);
    }
    Ok(out)
}

async fn load_blob_sizes(
    db: &D1Database,
    history_id: &Uuid,
    hashes: &BTreeSet<Hash>,
) -> Result<BTreeMap<Hash, u64>, ApiError> {
    let select = "SELECT hash, length(payload) AS size FROM blobs WHERE history_id = ?";
    let rows: Vec<BlobSizeRow> = query_by_hashes(db, select, history_id, hashes).await?;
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

async fn load_region_sizes(
    db: &D1Database,
    history_id: &Uuid,
    hashes: &BTreeSet<Hash>,
) -> Result<BTreeMap<Hash, u64>, ApiError> {
    let mut sizes = load_cached_sizes(db, history_id, "region_tree_sizes", hashes).await?;
    let missing: BTreeSet<Hash> = hashes
        .iter()
        .filter(|hash| !sizes.contains_key(*hash))
        .copied()
        .collect();
    if missing.is_empty() {
        return Ok(sizes);
    }
    // Snapshots written before the size tables existed are walked once on
    // read; a later push caches their replacement nodes.
    let nodes = load_nodes(db, history_id, "region_tree", &missing).await?;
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
    let blob_sizes = load_blob_sizes(db, history_id, &all_blobs).await?;
    for (hash, blobs) in region_blobs {
        let bytes = sum_referenced(&blobs, &blob_sizes, "blob")?;
        sizes.insert(hash, bytes);
    }
    Ok(sizes)
}

async fn load_dimension_sizes(
    db: &D1Database,
    history_id: &Uuid,
    hashes: &BTreeSet<Hash>,
) -> Result<BTreeMap<Hash, u64>, ApiError> {
    let mut sizes = load_cached_sizes(db, history_id, "dim_tree_sizes", hashes).await?;
    let missing: BTreeSet<Hash> = hashes
        .iter()
        .filter(|hash| !sizes.contains_key(*hash))
        .copied()
        .collect();
    if !missing.is_empty() {
        sizes.extend(load_uncached_dimension_sizes(db, history_id, &missing).await?);
    }
    Ok(sizes)
}

async fn load_uncached_dimension_sizes(
    db: &D1Database,
    history_id: &Uuid,
    missing: &BTreeSet<Hash>,
) -> Result<BTreeMap<Hash, u64>, ApiError> {
    let nodes = load_nodes(db, history_id, "dim_tree", missing).await?;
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
    let region_sizes = load_region_sizes(db, history_id, &all_regions).await?;
    let mut sizes = BTreeMap::new();
    for (hash, regions) in dim_regions {
        let bytes = sum_referenced(&regions, &region_sizes, "region")?;
        sizes.insert(hash, bytes);
    }
    Ok(sizes)
}

async fn load_cached_dimension_sizes_batched(
    db: &D1Database,
    needs: &BTreeMap<Uuid, BTreeSet<Hash>>,
) -> Result<BTreeMap<(Uuid, Hash), u64>, ApiError> {
    let mut queries = Vec::new();
    for (history_id, hashes) in needs {
        let all: Vec<Hash> = hashes.iter().copied().collect();
        for chunk in all.chunks(QUERY_BATCH) {
            queries.push(SizeQuery {
                history_id: *history_id,
                hashes: chunk.to_vec(),
            });
        }
    }
    let mut sizes = BTreeMap::new();
    for group in queries.chunks(STATEMENT_BATCH) {
        let mut prepared = Vec::with_capacity(group.len());
        for query in group {
            let sql = format!(
                "SELECT history_id, hash, bytes FROM dim_tree_sizes \
                 WHERE history_id = ? AND hash IN ({})",
                placeholders(query.hashes.len())
            );
            let mut binds = Vec::with_capacity(query.hashes.len() + 1);
            binds.push(D1Type::Blob(query.history_id.as_bytes()));
            for hash in &query.hashes {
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
                sizes.insert((row.history_id, hash), bytes);
            }
        }
    }
    Ok(sizes)
}

/// Total stored payload bytes of each listed repository's active main
/// snapshot, in the same order as `snapshots`. Cached dimension sizes are
/// fetched in batched D1 calls; legacy snapshots without cached rows fall
/// back per history.
pub(crate) async fn snapshot_totals(
    db: &D1Database,
    snapshots: &[SnapshotRoot],
) -> Result<Vec<u64>, ApiError> {
    if snapshots.is_empty() {
        return Ok(Vec::new());
    }
    let mut snapshot_hashes: Vec<Vec<Hash>> = Vec::with_capacity(snapshots.len());
    let mut needs: BTreeMap<Uuid, BTreeSet<Hash>> = BTreeMap::new();
    for snapshot in snapshots {
        let root_hash = hash_from_vec(snapshot.hash.clone())?;
        let root = RootNode::decode(&snapshot.node, RootHash::new(root_hash)).map_err(|err| {
            storage_error(format!(
                "root tree {} is invalid: {err}",
                hex_hash(root_hash)
            ))
        })?;
        let hashes: Vec<Hash> = root
            .entries()
            .iter()
            .map(|entry| *entry.hash().as_bytes())
            .collect();
        needs
            .entry(snapshot.history_id)
            .or_default()
            .extend(hashes.iter().copied());
        snapshot_hashes.push(hashes);
    }

    let mut sizes = load_cached_dimension_sizes_batched(db, &needs).await?;
    for (history_id, hashes) in &needs {
        let missing: BTreeSet<Hash> = hashes
            .iter()
            .filter(|hash| !sizes.contains_key(&(*history_id, **hash)))
            .copied()
            .collect();
        if missing.is_empty() {
            continue;
        }
        let extra = load_uncached_dimension_sizes(db, history_id, &missing).await?;
        for (hash, bytes) in extra {
            sizes.insert((*history_id, hash), bytes);
        }
    }

    let mut totals = Vec::with_capacity(snapshots.len());
    for (snapshot, hashes) in snapshots.iter().zip(&snapshot_hashes) {
        let mut total = 0u64;
        for hash in hashes {
            let bytes = sizes
                .get(&(snapshot.history_id, *hash))
                .copied()
                .ok_or_else(|| {
                    storage_error(format!("dimension size for {} is missing", hex_hash(*hash)))
                })?;
            total = total
                .checked_add(bytes)
                .ok_or_else(|| storage_error("repository size overflow"))?;
        }
        totals.push(total);
    }
    Ok(totals)
}

/// Stored payload bytes per dimension for the repository's active main
/// snapshot, in the root tree's canonical dimension order. A repository
/// without a main ref (no commits yet) answers an empty list.
pub(crate) async fn repository_dimensions(
    db: &D1Database,
    organization: &str,
    name: &str,
) -> Result<Vec<DimensionSize>, ApiError> {
    let row: Option<RootRow> = db
        .prepare(SELECT_ACTIVE_ROOT)
        .bind_refs(&[D1Type::Text(organization), D1Type::Text(name)])
        .map_err(storage_error)?
        .first(None)
        .await
        .map_err(storage_error)?;
    let Some(row) = row else {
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
    let sizes = load_dimension_sizes(db, &row.history_id, &dim_hashes).await?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::test_support;
    use sqlx::Row;
    use sqlx::sqlite::SqlitePool;

    fn hash(byte: u8) -> Vec<u8> {
        vec![byte; 32]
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

    async fn seed_snapshot(pool: &SqlitePool, org: &str, repo: &str) -> (Uuid, Uuid) {
        let organization = Uuid::now_v7();
        let history = Uuid::now_v7();
        let repository = Uuid::now_v7();
        test_support::seed_organization(pool, &organization, org).await;
        test_support::seed_history(pool, &history).await;
        test_support::seed_repository(pool, &organization, &repository, &history, repo).await;
        sqlx::query("INSERT INTO root_tree (history_id, hash, node) VALUES (?, ?, ?)")
            .bind(history.as_bytes().to_vec())
            .bind(hash(0x11))
            .bind(vec![1u8, 2, 3])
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
        .bind(hash(0x11))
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
}
