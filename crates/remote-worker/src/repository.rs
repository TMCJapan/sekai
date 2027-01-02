//! D1-backed hosted repository storage.
//!
//! A hosted repository lives in a shared fork-network history: the
//! `repository` UUID owns its refs, while commits, snapshot trees, and chunk
//! blobs are keyed by its `history_id`. This type implements the shared
//! [`sekai_storage::Repository`] and [`sekai_storage::BlobStore`] boundaries
//! for that storage, and keeps the hosted-only batch queries the sync and
//! history handlers need behind the same repository object.

use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use sekai_storage::{
    BlobStore, DimNode, RegionNode, Repository, RootNode, StorageError, TreeNodes, commit_hash,
};
use sekai_util::{
    ChunkHash, Commit, CommitEntry, CommitId, CommitRef, DimHash, Ref, RegionHash, RootHash,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;
use worker::{D1Database, D1PreparedStatement, D1Type, wasm_bindgen::JsValue};

use crate::routes::MAX_CLOSURE_COMMITS;

pub(crate) type Hash = [u8; 32];

/// Bound on bound parameters per D1 statement (D1 limits bound parameters).
pub(crate) const QUERY_BATCH: usize = 64;
/// Bound on statements per D1 batch call: chunked hash reads collapse into a
/// handful of round trips while keeping each request modest.
pub(crate) const STATEMENT_BATCH: usize = 32;
/// Bound on seed roots per recursive closure CTE query (one parameter is the
/// history id).
const CLOSURE_BATCH: usize = QUERY_BATCH - 1;
/// Bound on SQL statements in the single atomic D1 batch one push applies.
pub(crate) const MAX_PUSH_STATEMENTS: usize = 1000;

/// Largest accepted `~<n>` ancestor step. Matches [`MAX_CLOSURE_COMMITS`] so
/// a single history read cannot walk an unbounded first-parent chain.
pub(crate) const MAX_ANCESTOR_STEPS: u32 = 100_000;

/// Rows per multi-row size-cache insert (three bound parameters per row).
pub(crate) const SIZE_INSERT_ROWS: usize = 20;
/// Bound on statements per D1 batch while caching fallback sizes on read.
const SIZE_INSERT_STATEMENTS: usize = 32;

/// The repository address query shared by history, sync, and registry reads.
pub(crate) const SELECT_REPOSITORY: &str = "\
SELECT r.id, r.history_id
FROM repositories r
JOIN organizations o ON o.id = r.organization
WHERE o.name = ?1 AND r.name = ?2";

/// Advertised refs in full refname order, with their timestamps and hex
/// commit spellings for the wire responses.
pub(crate) const SELECT_REFS: &str = "\
SELECT name, lower(hex(commit_hash)) AS commit_hex, created_at_ms
FROM refs
WHERE repository_id = ?1
ORDER BY name COLLATE BINARY";

pub(crate) const SELECT_REF_TARGET: &str = "\
SELECT lower(hex(commit_hash)) AS commit_hex
FROM refs
WHERE repository_id = ?1 AND commit_hash = ?2
LIMIT 1";

pub(crate) const SELECT_COMMIT: &str = "\
SELECT lower(hex(commit_hash)) AS commit_hex
FROM commits
WHERE history_id = ?1 AND commit_hash = ?2";

/// Reachable commits whose hex spelling starts with a prefix, in one query.
/// Hex prefixes are matched as a byte range so the `(history_id,
/// commit_hash)` primary key serves the lookup instead of scanning every
/// commit through `lower(hex(commit_hash)) LIKE ?`.
pub(crate) const SELECT_REACHABLE_BY_PREFIX: &str = "\
WITH RECURSIVE reachable(commit_hash) AS (
    SELECT commit_hash FROM refs WHERE repository_id = ?1
    UNION
    SELECT p.parent_hash
    FROM reachable r
    CROSS JOIN commit_parents p
    WHERE p.history_id = ?2 AND p.commit_hash = r.commit_hash
    LIMIT ?6
)
SELECT lower(hex(c.commit_hash)) AS commit_hex
FROM commits c
JOIN reachable r ON r.commit_hash = c.commit_hash
WHERE c.history_id = ?2 AND c.commit_hash >= ?3 AND c.commit_hash < ?4
ORDER BY c.commit_hash
LIMIT ?5";

pub(crate) const SELECT_REACHABLE_BY_PREFIX_FROM: &str = "\
WITH RECURSIVE reachable(commit_hash) AS (
    SELECT commit_hash FROM refs WHERE repository_id = ?1
    UNION
    SELECT p.parent_hash
    FROM reachable r
    CROSS JOIN commit_parents p
    WHERE p.history_id = ?2 AND p.commit_hash = r.commit_hash
    LIMIT ?5
)
SELECT lower(hex(c.commit_hash)) AS commit_hex
FROM commits c
JOIN reachable r ON r.commit_hash = c.commit_hash
WHERE c.history_id = ?2 AND c.commit_hash >= ?3
ORDER BY c.commit_hash
LIMIT ?4";

/// Whether a commit is reachable by following parents from any of the
/// repository's own refs.
pub(crate) const SELECT_REACHABLE: &str = "\
WITH RECURSIVE reachable(commit_hash) AS (
    SELECT commit_hash FROM refs WHERE repository_id = ?1
    UNION
    SELECT p.parent_hash
    FROM reachable r
    CROSS JOIN commit_parents p
    WHERE p.history_id = ?2 AND p.commit_hash = r.commit_hash
    LIMIT ?4
)
SELECT lower(hex(commit_hash)) AS commit_hex
FROM reachable
WHERE commit_hash = ?3
LIMIT 1";

/// Follow the first parent (the smallest parent hash) `?3` steps from `?1`.
pub(crate) const SELECT_ANCESTOR: &str = "\
WITH RECURSIVE chain(commit_hash, depth) AS (
    SELECT ?1, 0
    UNION ALL
    SELECT p.parent_hash, c.depth + 1
    FROM chain c
    JOIN commit_parents p
      ON p.history_id = ?2
     AND p.commit_hash = c.commit_hash
     AND p.parent_hash = (
         SELECT MIN(parent.parent_hash)
         FROM commit_parents parent
         WHERE parent.history_id = p.history_id
           AND parent.commit_hash = p.commit_hash
     )
    WHERE c.depth < ?3
)
SELECT lower(hex(commit_hash)) AS commit_hex
FROM chain
WHERE depth = ?3";

/// The target commit followed by every ancestor, ordered by nearest depth.
pub(crate) const SELECT_COMMITS: &str = "\
WITH RECURSIVE ancestors(commit_hash, depth) AS (
    SELECT ?1, 0
    UNION
    SELECT p.parent_hash, a.depth + 1
    FROM ancestors a
    CROSS JOIN commit_parents p
    WHERE p.history_id = ?2
      AND p.commit_hash = a.commit_hash
      AND a.depth + 1 < ?3
)
SELECT lower(hex(c.commit_hash)) AS id, c.created_at_ms
FROM ancestors a
JOIN commits c ON c.history_id = ?2 AND c.commit_hash = a.commit_hash
GROUP BY c.commit_hash, c.created_at_ms
ORDER BY MIN(a.depth) ASC, c.created_at_ms DESC, c.commit_hash ASC
LIMIT ?3";

/// Active branch's commit tree for the repository addressed by (`?1`, `?2`).
pub(crate) const SELECT_ACTIVE_ROOT: &str = "\
SELECT r.history_id, rt.hash, rt.node
FROM repositories r
JOIN organizations o ON o.id = r.organization
JOIN refs f ON f.repository_id = r.id AND f.name = 'refs/heads/main'
JOIN commits c ON c.history_id = f.history_id AND c.commit_hash = f.commit_hash
JOIN root_tree rt ON rt.history_id = c.history_id AND rt.hash = c.root_hash
WHERE o.name = ?1 AND r.name = ?2";

const INSERT_BLOB: &str = "\
INSERT OR IGNORE INTO blobs (history_id, hash, payload) VALUES (?1, ?2, ?3)";
const INSERT_REGION_SIZE: &str = "\
INSERT OR IGNORE INTO region_tree_sizes (history_id, hash, bytes) VALUES (?1, ?2, ?3)";
const INSERT_DIM_SIZE: &str = "\
INSERT OR IGNORE INTO dim_tree_sizes (history_id, hash, bytes) VALUES (?1, ?2, ?3)";
const INSERT_ROOT: &str = "\
INSERT OR IGNORE INTO root_tree (history_id, hash, node) VALUES (?1, ?2, ?3)";
const INSERT_DIM: &str = "\
INSERT OR IGNORE INTO dim_tree (history_id, hash, node) VALUES (?1, ?2, ?3)";
const INSERT_REGION: &str = "\
INSERT OR IGNORE INTO region_tree (history_id, hash, node) VALUES (?1, ?2, ?3)";
const INSERT_COMMIT: &str = "\
INSERT OR IGNORE INTO commits (history_id, commit_hash, created_at_ms, root_hash)
VALUES (?1, ?2, ?3, ?4)";
const INSERT_PARENT: &str = "\
INSERT OR IGNORE INTO commit_parents (history_id, commit_hash, parent_hash)
VALUES (?1, ?2, ?3)";
/// Marker carried in [`GUARD_REF`]'s invalid JSON path so a CAS conflict can
/// be told apart from unrelated batch errors.
pub(crate) const REF_CHANGED_GUARD_MARKER: &str = "sekai push ref changed";
pub(crate) const GUARD_REF: &str = "\
SELECT CASE
    WHEN (SELECT commit_hash FROM refs WHERE repository_id = ?1 AND name = ?2) IS ?3
    THEN 1
    ELSE json_extract('{}', 'sekai push ref changed')
END";
pub(crate) const INSERT_REF: &str = "\
INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
VALUES (?1, ?2, ?3, ?4, ?5)";
pub(crate) const UPDATE_REF: &str = "\
UPDATE refs SET commit_hash = ?1 WHERE repository_id = ?2 AND name = ?3";
const DELETE_REF: &str = "\
DELETE FROM refs WHERE repository_id = ?1 AND name = ?2";

/// One advertised ref with its stored timestamp.
#[derive(Debug, Clone)]
pub(crate) struct RefEntry {
    pub name: String,
    pub commit: Hash,
    pub created_at_ms: i64,
}

/// One stored commit's metadata needed to rebuild its wire payload.
#[derive(Debug, Clone)]
pub(crate) struct CommitRow {
    pub created_at_ms: u64,
    pub root: Hash,
}

/// One commit in a history page.
#[derive(Debug, Clone)]
pub(crate) struct CommitSummary {
    pub id: CommitId,
    pub created_at_ms: i64,
}

/// Active main snapshot root of one repository.
#[derive(Deserialize)]
pub(crate) struct RootRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    pub history_id: Uuid,
    pub hash: Vec<u8>,
    pub node: Vec<u8>,
}

/// Snapshot-tree table selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TreeTable {
    Root,
    Dim,
    Region,
}

impl TreeTable {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Root => "root_tree",
            Self::Dim => "dim_tree",
            Self::Region => "region_tree",
        }
    }
}

/// Derived size table selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SizeTable {
    Dim,
    Region,
}

impl SizeTable {
    const fn name(self) -> &'static str {
        match self {
            Self::Dim => "dim_tree_sizes",
            Self::Region => "region_tree_sizes",
        }
    }
}

/// One ref move written by [`RemoteRepository::apply_push`].
#[derive(Debug, Clone)]
pub(crate) struct PushCommandWrite {
    pub name: Ref,
    pub old: Option<Hash>,
    pub new: Option<Hash>,
}

/// All writes one accepted push applies in one transaction.
#[derive(Debug, Default)]
pub(crate) struct PushWrites {
    pub blobs: Vec<(Hash, Vec<u8>)>,
    pub roots: Vec<(Hash, Vec<u8>)>,
    pub dims: Vec<(Hash, Vec<u8>)>,
    pub regions: Vec<(Hash, Vec<u8>)>,
    pub region_sizes: Vec<(Hash, u64)>,
    pub dim_sizes: Vec<(Hash, u64)>,
    pub commits: Vec<(Hash, Commit, Vec<Hash>)>,
    pub commands: Vec<PushCommandWrite>,
}

/// Failure of a closure walk.
#[derive(Debug)]
pub(crate) enum ClosureError {
    /// The ancestry exceeded [`MAX_CLOSURE_COMMITS`].
    TooLarge,
    /// A backend read failed.
    Storage(StorageError),
}

impl From<StorageError> for ClosureError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

/// Failure while applying a push batch.
#[derive(Debug)]
pub(crate) enum PushApplyError {
    /// A compare-and-swap guard detected a concurrent ref update.
    RefChanged,
    /// The push would issue more statements than one D1 batch may carry.
    TooManyStatements(usize),
    /// A backend write failed.
    Storage(StorageError),
}

impl From<StorageError> for PushApplyError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

/// D1 numbers are JavaScript doubles, and `D1Type::Integer` narrows to i32;
/// bind size values through the full 53-bit integer range instead.
#[allow(clippy::cast_precision_loss)]
const fn d1_size_number(bytes: i64) -> D1Type<'static> {
    D1Type::Real(bytes as f64)
}

/// Backend error source for D1/worker failures.
#[derive(Debug)]
struct D1Source(String);

impl fmt::Display for D1Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for D1Source {}

pub(crate) fn d1_error(error: impl fmt::Display) -> StorageError {
    StorageError::backend("d1", D1Source(error.to_string()))
}

/// One SQL statement with its bound parameters, ready for a D1 batch call.
pub(crate) type BoundStatement<'a> = (String, Vec<D1Type<'a>>);

pub(crate) fn hash_from_vec(bytes: Vec<u8>) -> Result<Hash, StorageError> {
    bytes
        .try_into()
        .map_err(|bytes: Vec<u8>| StorageError::InvalidHashLength { len: bytes.len() })
}

fn parse_hex_commit(hex: &str) -> Result<CommitId, StorageError> {
    CommitId::from_hex(hex.as_bytes())
        .map_err(|err| d1_error(format!("invalid stored commit: {err}")))
}

pub(crate) fn placeholders(count: usize) -> String {
    let mut sql = String::with_capacity(count.saturating_mul(2));
    for index in 0..count {
        if index > 0 {
            sql.push(',');
        }
        sql.push('?');
    }
    sql
}

pub(crate) async fn query_rows<T: DeserializeOwned>(
    db: &D1Database,
    sql: &str,
    binds: &[D1Type<'_>],
) -> Result<Vec<T>, StorageError> {
    db.prepare(sql)
        .bind_refs(binds)
        .map_err(d1_error)?
        .all()
        .await
        .map_err(d1_error)?
        .results::<T>()
        .map_err(d1_error)
}

async fn query_rows_batched<T: DeserializeOwned>(
    db: &D1Database,
    statements: &[BoundStatement<'_>],
) -> Result<Vec<T>, StorageError> {
    let mut rows = Vec::new();
    for group in statements.chunks(STATEMENT_BATCH) {
        let prepared = group
            .iter()
            .map(|(sql, binds)| {
                db.prepare(sql.as_str())
                    .bind_refs(binds.as_slice())
                    .map_err(d1_error)
            })
            .collect::<Result<Vec<_>, StorageError>>()?;
        let results = db.batch(prepared).await.map_err(d1_error)?;
        for result in results {
            rows.extend(result.results::<T>().map_err(d1_error)?);
        }
    }
    Ok(rows)
}

/// Build one history-scoped `IN (...)` statement per query batch.
pub(crate) fn hash_statements<'a>(
    history_id: &'a Uuid,
    hashes: &'a [Hash],
    sql: impl Fn(usize) -> String,
) -> Vec<BoundStatement<'a>> {
    hashes
        .chunks(QUERY_BATCH)
        .map(|chunk| {
            let mut binds = Vec::with_capacity(chunk.len() + 1);
            binds.push(D1Type::Blob(history_id.as_bytes()));
            for hash in chunk {
                binds.push(D1Type::Blob(&hash[..]));
            }
            (sql(chunk.len()), binds)
        })
        .collect()
}

/// SQL for a recursive closure over `commit_parents` seeded with `seed_count`
/// roots. Binds are the seeds in order, then the history id.
pub(crate) fn closure_sql(seed_count: usize) -> String {
    let mut sql = String::from(
        "WITH RECURSIVE closure(commit_hash) AS (\
         SELECT ?",
    );
    for _ in 1..seed_count {
        sql.push_str(" UNION SELECT ?");
    }
    sql.push_str(
        " UNION SELECT parent_hash FROM closure \
          CROSS JOIN commit_parents \
          WHERE commit_parents.history_id = ? \
            AND commit_parents.commit_hash = closure.commit_hash) \
          SELECT commit_hash FROM closure LIMIT ",
    );
    sql.push_str(&(MAX_CLOSURE_COMMITS + 1).to_string());
    sql
}

pub(crate) fn is_ref_changed_message(message: &str) -> bool {
    message.contains(REF_CHANGED_GUARD_MARKER)
}

/// The inclusive lower and exclusive upper 32-byte bounds for commits whose
/// hex spelling starts with `prefix`. `None` for the upper bound means the
/// prefix ends in enough `f` nibbles that no larger bound fits in 32 bytes.
pub(crate) fn prefix_range(prefix: &str) -> Option<([u8; 32], Option<[u8; 32]>)> {
    const fn hex_nibble(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    let digits = prefix.as_bytes();
    if digits.is_empty() || digits.len() > 63 {
        return None;
    }
    let odd = digits.len() % 2 == 1;
    let byte_len = digits.len().div_ceil(2);
    let mut low = [0u8; 32];
    for (index, &digit) in digits.iter().enumerate() {
        let nibble = hex_nibble(digit)?;
        if index % 2 == 0 {
            low[index / 2] = nibble << 4;
        } else {
            low[index / 2] |= nibble;
        }
    }
    let mut high = low;
    let mut carry = if odd { 0x10u16 } else { 0x01u16 };
    let mut index = byte_len;
    while carry > 0 && index > 0 {
        index -= 1;
        let sum = u16::from(high[index]) + carry;
        high[index] = u8::try_from(sum & 0xff).ok()?;
        carry = sum >> 8;
    }
    let upper = (carry == 0).then_some(high);
    Some((low, upper))
}

#[derive(Deserialize)]
struct RepositoryDbRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    id: Uuid,
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    history_id: Uuid,
}

#[derive(Deserialize)]
struct ParentRow {
    parent_hash: Vec<u8>,
}

#[derive(Deserialize)]
struct CommitDbRow {
    commit_hash: Vec<u8>,
    created_at_ms: i64,
    root_hash: Vec<u8>,
}

#[derive(Deserialize)]
struct CommitHexRow {
    commit_hex: String,
}

#[derive(Deserialize)]
struct CommitPageRow {
    id: String,
    created_at_ms: i64,
}

#[derive(Deserialize)]
struct RefDbRow {
    name: String,
    commit_hash: Vec<u8>,
}

#[derive(Deserialize)]
struct RefHexRow {
    name: String,
    commit_hex: String,
    created_at_ms: i64,
}

#[derive(Deserialize)]
struct RefTargetHexRow {
    #[serde(rename = "commit_hex")]
    _commit_hex: String,
}

#[derive(Deserialize)]
struct NodeDbRow {
    hash: Vec<u8>,
    node: Vec<u8>,
}

#[derive(Deserialize)]
struct BlobDbRow {
    hash: Vec<u8>,
    payload: Vec<u8>,
}

#[derive(Deserialize)]
struct HashSizeDbRow {
    hash: Vec<u8>,
    size: i64,
}

#[derive(Deserialize)]
struct HashRow {
    hash: Vec<u8>,
}

#[derive(Deserialize)]
struct PresentRow {
    #[serde(rename = "present")]
    _present: i64,
}

/// A repository backed by the worker's D1 database.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RemoteRepository<'db> {
    repository: Option<Uuid>,
    history_id: Uuid,
    db: &'db D1Database,
}

impl<'db> RemoteRepository<'db> {
    /// Construct a repository handle from a resolved repository row.
    pub(crate) const fn new(db: &'db D1Database, repository: Uuid, history_id: Uuid) -> Self {
        Self {
            repository: Some(repository),
            history_id,
            db,
        }
    }

    /// A handle for history-scoped object operations when only the history
    /// identifier is known (for example a repository listing).
    pub(crate) const fn in_history(db: &'db D1Database, history_id: Uuid) -> Self {
        Self {
            repository: None,
            history_id,
            db,
        }
    }

    /// Resolve a repository by its organization and name.
    pub(crate) async fn open(
        db: &'db D1Database,
        organization: &str,
        name: &str,
    ) -> Result<Option<Self>, StorageError> {
        let row: Option<RepositoryDbRow> = db
            .prepare(SELECT_REPOSITORY)
            .bind_refs(&[D1Type::Text(organization), D1Type::Text(name)])
            .map_err(d1_error)?
            .first(None)
            .await
            .map_err(d1_error)?;
        Ok(row.map(|row| Self {
            repository: Some(row.id),
            history_id: row.history_id,
            db,
        }))
    }

    /// The repository id, or an error when this handle is history-scoped only.
    pub(crate) fn repository_id(&self) -> Result<Uuid, StorageError> {
        self.repository
            .ok_or_else(|| d1_error("repository-scoped operation called on a history-only handle"))
    }

    pub(crate) const fn history_id(&self) -> Uuid {
        self.history_id
    }

    async fn node_bytes(
        &self,
        table: TreeTable,
        hash: Hash,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        const SQL_PREFIX: &str = "SELECT node FROM ";
        const SQL_SUFFIX: &str = " WHERE history_id = ?1 AND hash = ?2 LIMIT 1";
        let sql = format!("{SQL_PREFIX}{}{SQL_SUFFIX}", table.name());
        let row: Option<NodeOnly> = self
            .db
            .prepare(sql)
            .bind_refs(&[
                D1Type::Blob(self.history_id.as_bytes()),
                D1Type::Blob(&hash),
            ])
            .map_err(d1_error)?
            .first(None)
            .await
            .map_err(d1_error)?;
        Ok(row.map(|row| row.node))
    }

    pub(crate) async fn stored_commit(&self, commit: CommitId) -> Result<bool, StorageError> {
        let row: Option<CommitHexRow> = self
            .db
            .prepare(SELECT_COMMIT)
            .bind_refs(&[
                D1Type::Blob(self.history_id.as_bytes()),
                D1Type::Blob(&commit.0),
            ])
            .map_err(d1_error)?
            .first(None)
            .await
            .map_err(d1_error)?;
        Ok(row.is_some())
    }

    /// Advertised refs in full refname order with their stored timestamps.
    pub(crate) async fn refs(&self) -> Result<Vec<RefEntry>, StorageError> {
        let repository = self.repository_id()?;
        let rows: Vec<RefHexRow> =
            query_rows(self.db, SELECT_REFS, &[D1Type::Blob(repository.as_bytes())]).await?;
        rows.into_iter()
            .map(|row| {
                let commit = parse_hex_commit(&row.commit_hex)?;
                Ok(RefEntry {
                    name: row.name,
                    commit: commit.0,
                    created_at_ms: row.created_at_ms,
                })
            })
            .collect()
    }

    pub(crate) async fn reachable_commits_with_prefix(
        &self,
        prefix: &str,
        limit: usize,
    ) -> Result<Vec<CommitId>, StorageError> {
        let Some((low, high)) = prefix_range(prefix) else {
            return Err(d1_error(format!("invalid commit prefix {prefix:?}")));
        };
        let repository = self.repository_id()?;
        let limit = i32::try_from(limit).map_err(d1_error)?;
        let closure_limit = i32::try_from(MAX_CLOSURE_COMMITS).map_err(d1_error)?;
        let rows: Vec<CommitHexRow> = if let Some(high) = high {
            query_rows(
                self.db,
                SELECT_REACHABLE_BY_PREFIX,
                &[
                    D1Type::Blob(repository.as_bytes()),
                    D1Type::Blob(self.history_id.as_bytes()),
                    D1Type::Blob(&low),
                    D1Type::Blob(&high),
                    D1Type::Integer(limit),
                    D1Type::Integer(closure_limit),
                ],
            )
            .await?
        } else {
            query_rows(
                self.db,
                SELECT_REACHABLE_BY_PREFIX_FROM,
                &[
                    D1Type::Blob(repository.as_bytes()),
                    D1Type::Blob(self.history_id.as_bytes()),
                    D1Type::Blob(&low),
                    D1Type::Integer(limit),
                    D1Type::Integer(closure_limit),
                ],
            )
            .await?
        };
        rows.iter()
            .map(|row| parse_hex_commit(&row.commit_hex))
            .collect()
    }

    pub(crate) async fn ancestor(
        &self,
        commit: CommitId,
        steps: u32,
    ) -> Result<Option<CommitId>, StorageError> {
        if steps == 0 {
            return Ok(Some(commit));
        }
        if steps > MAX_ANCESTOR_STEPS {
            return Ok(None);
        }
        let Ok(steps) = i32::try_from(steps) else {
            return Ok(None);
        };
        let row: Option<CommitHexRow> = self
            .db
            .prepare(SELECT_ANCESTOR)
            .bind_refs(&[
                D1Type::Blob(&commit.0),
                D1Type::Blob(self.history_id.as_bytes()),
                D1Type::Integer(steps),
            ])
            .map_err(d1_error)?
            .first(None)
            .await
            .map_err(d1_error)?;
        row.map(|row| parse_hex_commit(&row.commit_hex)).transpose()
    }

    pub(crate) async fn is_reachable(&self, commit: CommitId) -> Result<bool, StorageError> {
        let repository = self.repository_id()?;
        let tip: Option<RefTargetHexRow> = self
            .db
            .prepare(SELECT_REF_TARGET)
            .bind_refs(&[D1Type::Blob(repository.as_bytes()), D1Type::Blob(&commit.0)])
            .map_err(d1_error)?
            .first(None)
            .await
            .map_err(d1_error)?;
        if tip.is_some() {
            return Ok(true);
        }
        let closure_limit = i32::try_from(MAX_CLOSURE_COMMITS).map_err(d1_error)?;
        let reachable: Option<CommitHexRow> = self
            .db
            .prepare(SELECT_REACHABLE)
            .bind_refs(&[
                D1Type::Blob(repository.as_bytes()),
                D1Type::Blob(self.history_id.as_bytes()),
                D1Type::Blob(&commit.0),
                D1Type::Integer(closure_limit),
            ])
            .map_err(d1_error)?
            .first(None)
            .await
            .map_err(d1_error)?;
        Ok(reachable.is_some())
    }

    /// The target commit and its ancestors, newest first, capped at `limit`.
    pub(crate) async fn commits_page(
        &self,
        target: CommitId,
        limit: i32,
    ) -> Result<Vec<CommitSummary>, StorageError> {
        let rows: Vec<CommitPageRow> = query_rows(
            self.db,
            SELECT_COMMITS,
            &[
                D1Type::Blob(&target.0),
                D1Type::Blob(self.history_id.as_bytes()),
                D1Type::Integer(limit),
            ],
        )
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(CommitSummary {
                    id: parse_hex_commit(&row.id)?,
                    created_at_ms: row.created_at_ms,
                })
            })
            .collect()
    }

    /// Stored commit metadata for each requested hash.
    pub(crate) async fn commits(
        &self,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, CommitRow>, StorageError> {
        let mut out = BTreeMap::new();
        if hashes.is_empty() {
            return Ok(out);
        }
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(&self.history_id, &all, |count| {
            format!(
                "SELECT commit_hash, created_at_ms, root_hash FROM commits \
                 WHERE history_id = ? AND commit_hash IN ({})",
                placeholders(count)
            )
        });
        let rows: Vec<CommitDbRow> = query_rows_batched(self.db, &statements).await?;
        for row in rows {
            let hash = hash_from_vec(row.commit_hash)?;
            let root = hash_from_vec(row.root_hash)?;
            let created_at_ms = u64::try_from(row.created_at_ms).map_err(|_| {
                StorageError::InvalidHistoryValue {
                    column: "created_at_ms",
                    value: row.created_at_ms,
                }
            })?;
            out.insert(
                hash,
                CommitRow {
                    created_at_ms,
                    root,
                },
            );
        }
        Ok(out)
    }

    /// Parent edges for each requested commit hash.
    pub(crate) async fn parents(
        &self,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, Vec<Hash>>, StorageError> {
        let mut out: BTreeMap<Hash, Vec<Hash>> = BTreeMap::new();
        if hashes.is_empty() {
            return Ok(out);
        }
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(&self.history_id, &all, |count| {
            format!(
                "SELECT commit_hash, parent_hash FROM commit_parents \
                 WHERE history_id = ? AND commit_hash IN ({}) \
                 ORDER BY commit_hash, parent_hash",
                placeholders(count)
            )
        });
        let rows: Vec<ParentEdgeRow> = query_rows_batched(self.db, &statements).await?;
        for row in rows {
            let child = hash_from_vec(row.commit_hash)?;
            let parent = hash_from_vec(row.parent_hash)?;
            out.entry(child).or_default().push(parent);
        }
        Ok(out)
    }

    /// The parent closure of `roots`, bounded by [`MAX_CLOSURE_COMMITS`].
    pub(crate) async fn closure(
        &self,
        roots: &BTreeSet<Hash>,
    ) -> Result<BTreeSet<Hash>, ClosureError> {
        let mut out = BTreeSet::new();
        if roots.is_empty() {
            return Ok(out);
        }
        let all: Vec<Hash> = roots.iter().copied().collect();
        for chunk in all.chunks(CLOSURE_BATCH) {
            let sql = closure_sql(chunk.len());
            let mut binds = Vec::with_capacity(chunk.len() + 1);
            for hash in chunk {
                binds.push(D1Type::Blob(&hash[..]));
            }
            binds.push(D1Type::Blob(self.history_id.as_bytes()));
            let rows: Vec<ClosureDbRow> = query_rows(self.db, &sql, &binds).await?;
            if rows.len() > MAX_CLOSURE_COMMITS {
                return Err(ClosureError::TooLarge);
            }
            for row in rows {
                out.insert(hash_from_vec(row.commit_hash)?);
                if out.len() > MAX_CLOSURE_COMMITS {
                    return Err(ClosureError::TooLarge);
                }
            }
        }
        Ok(out)
    }

    /// Stored byte sizes of the requested tree nodes.
    pub(crate) async fn tree_node_sizes(
        &self,
        table: TreeTable,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, usize>, StorageError> {
        let mut out = BTreeMap::new();
        if hashes.is_empty() {
            return Ok(out);
        }
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(&self.history_id, &all, |count| {
            format!(
                "SELECT hash, length(node) AS size FROM {} \
                 WHERE history_id = ? AND hash IN ({})",
                table.name(),
                placeholders(count)
            )
        });
        let rows: Vec<HashSizeDbRow> = query_rows_batched(self.db, &statements).await?;
        for row in rows {
            let hash = hash_from_vec(row.hash)?;
            let size =
                usize::try_from(row.size).map_err(|_| StorageError::InvalidHistoryValue {
                    column: "size",
                    value: row.size,
                })?;
            out.insert(hash, size);
        }
        Ok(out)
    }

    /// Stored bytes of the requested tree nodes.
    pub(crate) async fn tree_nodes(
        &self,
        table: TreeTable,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, Vec<u8>>, StorageError> {
        let mut out = BTreeMap::new();
        if hashes.is_empty() {
            return Ok(out);
        }
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(&self.history_id, &all, |count| {
            format!(
                "SELECT hash, node FROM {} \
                 WHERE history_id = ? AND hash IN ({})",
                table.name(),
                placeholders(count)
            )
        });
        let rows: Vec<NodeDbRow> = query_rows_batched(self.db, &statements).await?;
        for row in rows {
            out.insert(hash_from_vec(row.hash)?, row.node);
        }
        Ok(out)
    }

    /// Stored payload sizes of the requested blobs.
    pub(crate) async fn blob_sizes(
        &self,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, usize>, StorageError> {
        let mut out = BTreeMap::new();
        if hashes.is_empty() {
            return Ok(out);
        }
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(&self.history_id, &all, |count| {
            format!(
                "SELECT hash, length(payload) AS size FROM blobs \
                 WHERE history_id = ? AND hash IN ({})",
                placeholders(count)
            )
        });
        let rows: Vec<HashSizeDbRow> = query_rows_batched(self.db, &statements).await?;
        for row in rows {
            let hash = hash_from_vec(row.hash)?;
            let size =
                usize::try_from(row.size).map_err(|_| StorageError::InvalidHistoryValue {
                    column: "size",
                    value: row.size,
                })?;
            out.insert(hash, size);
        }
        Ok(out)
    }

    /// Loaded payloads of the requested blobs.
    pub(crate) async fn blobs(
        &self,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, Vec<u8>>, StorageError> {
        let mut out = BTreeMap::new();
        if hashes.is_empty() {
            return Ok(out);
        }
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(&self.history_id, &all, |count| {
            format!(
                "SELECT hash, payload FROM blobs \
                 WHERE history_id = ? AND hash IN ({})",
                placeholders(count)
            )
        });
        let rows: Vec<BlobDbRow> = query_rows_batched(self.db, &statements).await?;
        for row in rows {
            out.insert(hash_from_vec(row.hash)?, row.payload);
        }
        Ok(out)
    }

    /// Which of `hashes` already exist in the history's blob table.
    pub(crate) async fn blobs_exist(
        &self,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeSet<Hash>, StorageError> {
        let mut out = BTreeSet::new();
        if hashes.is_empty() {
            return Ok(out);
        }
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(&self.history_id, &all, |count| {
            format!(
                "SELECT hash FROM blobs WHERE history_id = ? AND hash IN ({})",
                placeholders(count)
            )
        });
        let rows: Vec<HashRow> = query_rows_batched(self.db, &statements).await?;
        for row in rows {
            out.insert(hash_from_vec(row.hash)?);
        }
        Ok(out)
    }

    /// Cached region-node payload sizes from `region_tree_sizes`.
    pub(crate) async fn region_sizes(
        &self,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, u64>, StorageError> {
        self.stored_tree_sizes("region_tree_sizes", hashes).await
    }

    async fn stored_tree_sizes(
        &self,
        table: &str,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, u64>, StorageError> {
        let mut out = BTreeMap::new();
        if hashes.is_empty() {
            return Ok(out);
        }
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(&self.history_id, &all, |count| {
            format!(
                "SELECT hash, bytes AS size FROM {table} \
                 WHERE history_id = ? AND hash IN ({})",
                placeholders(count)
            )
        });
        let rows: Vec<HashSizeDbRow> = query_rows_batched(self.db, &statements).await?;
        for row in rows {
            let hash = hash_from_vec(row.hash)?;
            let size = u64::try_from(row.size).map_err(|_| StorageError::InvalidHistoryValue {
                column: "bytes",
                value: row.size,
            })?;
            out.insert(hash, size);
        }
        Ok(out)
    }

    /// Cached derived sizes for dimension or region nodes.
    pub(crate) async fn cached_sizes(
        &self,
        table: SizeTable,
        hashes: &BTreeSet<Hash>,
    ) -> Result<BTreeMap<Hash, u64>, StorageError> {
        self.stored_tree_sizes(table.name(), hashes).await
    }

    /// Persist derived node sizes with the first-entry-wins rule.
    pub(crate) async fn cache_sizes(
        &self,
        table: SizeTable,
        sizes: &BTreeMap<Hash, u64>,
    ) -> Result<(), StorageError> {
        if sizes.is_empty() {
            return Ok(());
        }
        let entries = sizes
            .iter()
            .map(|(hash, bytes)| {
                let bytes = i64::try_from(*bytes).map_err(|_| StorageError::InvalidSize(*bytes))?;
                Ok((*hash, bytes))
            })
            .collect::<Result<Vec<_>, StorageError>>()?;
        let table = table.name();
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
                binds.push(D1Type::Blob(self.history_id.as_bytes()));
                binds.push(D1Type::Blob(&hash[..]));
                binds.push(d1_size_number(*bytes));
            }
            batch.push(self.db.prepare(&sql).bind_refs(&binds).map_err(d1_error)?);
            if batch.len() == SIZE_INSERT_STATEMENTS {
                self.db
                    .batch(std::mem::take(&mut batch))
                    .await
                    .map_err(d1_error)?;
            }
        }
        if !batch.is_empty() {
            self.db.batch(batch).await.map_err(d1_error)?;
        }
        Ok(())
    }

    /// Apply all push writes and compare-and-swap ref commands atomically.
    pub(crate) async fn apply_push(
        &self,
        writes: &PushWrites,
        now_ms: i64,
    ) -> Result<(), PushApplyError> {
        let history = self.history_id.as_bytes();
        let repository = self.repository_id()?;
        let repo = repository.as_bytes();
        let mut statements = Vec::new();

        for command in &writes.commands {
            let full = command.name.full_name();
            let old_hash = command.old;
            let guard_binds = [
                PushBind::Blob(repo),
                PushBind::Text(&full),
                old_hash
                    .as_ref()
                    .map_or(PushBind::Null, |hash| PushBind::Blob(&hash[..])),
            ];
            statements.push(prepare_push(self.db, GUARD_REF, &guard_binds)?);
        }

        for (hash, payload) in &writes.blobs {
            statements.push(prepare_push(
                self.db,
                INSERT_BLOB,
                &[
                    PushBind::Blob(history),
                    PushBind::Blob(hash),
                    PushBind::Blob(payload),
                ],
            )?);
        }
        for (hash, node) in &writes.regions {
            statements.push(prepare_push(
                self.db,
                INSERT_REGION,
                &[
                    PushBind::Blob(history),
                    PushBind::Blob(hash),
                    PushBind::Blob(node),
                ],
            )?);
        }
        for (hash, bytes) in &writes.region_sizes {
            let bytes = i64::try_from(*bytes).map_err(|_| StorageError::InvalidSize(*bytes))?;
            statements.push(prepare_push(
                self.db,
                INSERT_REGION_SIZE,
                &[
                    PushBind::Blob(history),
                    PushBind::Blob(hash),
                    PushBind::Int(bytes),
                ],
            )?);
        }
        for (hash, node) in &writes.dims {
            statements.push(prepare_push(
                self.db,
                INSERT_DIM,
                &[
                    PushBind::Blob(history),
                    PushBind::Blob(hash),
                    PushBind::Blob(node),
                ],
            )?);
        }
        for (hash, bytes) in &writes.dim_sizes {
            let bytes = i64::try_from(*bytes).map_err(|_| StorageError::InvalidSize(*bytes))?;
            statements.push(prepare_push(
                self.db,
                INSERT_DIM_SIZE,
                &[
                    PushBind::Blob(history),
                    PushBind::Blob(hash),
                    PushBind::Int(bytes),
                ],
            )?);
        }
        for (hash, node) in &writes.roots {
            statements.push(prepare_push(
                self.db,
                INSERT_ROOT,
                &[
                    PushBind::Blob(history),
                    PushBind::Blob(hash),
                    PushBind::Blob(node),
                ],
            )?);
        }
        for (hash, commit, _parents) in &writes.commits {
            let timestamp = i64::try_from(commit.created_at_ms)
                .map_err(|_| d1_error("commit timestamp out of range"))?;
            statements.push(prepare_push(
                self.db,
                INSERT_COMMIT,
                &[
                    PushBind::Blob(history),
                    PushBind::Blob(hash),
                    PushBind::Int(timestamp),
                    PushBind::Blob(commit.root.as_bytes()),
                ],
            )?);
        }
        for (hash, _commit, parents) in &writes.commits {
            for parent in parents {
                statements.push(prepare_push(
                    self.db,
                    INSERT_PARENT,
                    &[
                        PushBind::Blob(history),
                        PushBind::Blob(hash),
                        PushBind::Blob(parent),
                    ],
                )?);
            }
        }

        for command in &writes.commands {
            let full = command.name.full_name();
            match (command.old, command.new) {
                (_, None) => {
                    statements.push(prepare_push(
                        self.db,
                        DELETE_REF,
                        &[PushBind::Blob(repo), PushBind::Text(&full)],
                    )?);
                }
                (Some(_), Some(new)) => {
                    statements.push(prepare_push(
                        self.db,
                        UPDATE_REF,
                        &[
                            PushBind::Blob(&new),
                            PushBind::Blob(repo),
                            PushBind::Text(&full),
                        ],
                    )?);
                }
                (None, Some(new)) => {
                    statements.push(prepare_push(
                        self.db,
                        INSERT_REF,
                        &[
                            PushBind::Blob(repo),
                            PushBind::Blob(history),
                            PushBind::Text(&full),
                            PushBind::Blob(&new),
                            PushBind::Int(now_ms),
                        ],
                    )?);
                }
            }
        }

        if statements.len() > MAX_PUSH_STATEMENTS {
            return Err(PushApplyError::TooManyStatements(statements.len()));
        }
        match self.db.batch(statements).await {
            Ok(_) => Ok(()),
            Err(err) => {
                let message = err.to_string();
                let guard_aborted = is_ref_changed_message(&message)
                    || matches!(
                        &err,
                        worker::Error::D1(source)
                            if is_ref_changed_message(&source.cause())
                    );
                if guard_aborted {
                    Err(PushApplyError::RefChanged)
                } else {
                    Err(PushApplyError::Storage(d1_error(err)))
                }
            }
        }
    }

    /// Resolve the active main snapshot root by repository address.
    pub(crate) async fn active_root(
        db: &'db D1Database,
        organization: &str,
        name: &str,
    ) -> Result<Option<RootRow>, StorageError> {
        let row: Option<RootRow> = db
            .prepare(SELECT_ACTIVE_ROOT)
            .bind_refs(&[D1Type::Text(organization), D1Type::Text(name)])
            .map_err(d1_error)?
            .first(None)
            .await
            .map_err(d1_error)?;
        Ok(row)
    }
}

#[derive(Deserialize)]
struct NodeOnly {
    node: Vec<u8>,
}

#[derive(Deserialize)]
struct ParentEdgeRow {
    commit_hash: Vec<u8>,
    parent_hash: Vec<u8>,
}

#[derive(Deserialize)]
struct ClosureDbRow {
    commit_hash: Vec<u8>,
}

enum PushBind<'a> {
    Blob(&'a [u8]),
    Text(&'a str),
    Int(i64),
    Null,
}

#[allow(clippy::cast_precision_loss)]
fn prepare_push(
    db: &D1Database,
    sql: &str,
    binds: &[PushBind<'_>],
) -> Result<D1PreparedStatement, StorageError> {
    let values: Vec<JsValue> = binds
        .iter()
        .map(|bind| match bind {
            PushBind::Blob(value) => JsValue::from(&D1Type::Blob(value)),
            PushBind::Text(value) => JsValue::from(&D1Type::Text(value)),
            PushBind::Int(value) => JsValue::from_f64(*value as f64),
            PushBind::Null => JsValue::NULL,
        })
        .collect();
    db.prepare(sql).bind(&values).map_err(d1_error)
}

/// The worker's D1 futures hold single-threaded JS handles, which are
/// `!Send`. The shared storage traits keep their `Send` bounds for native
/// tokio callers, so this wrapper lets the Workers-only D1 implementation
/// satisfy them on the worker's single execution thread.
struct SendFuture<F>(F);

// SAFETY: Cloudflare Workers runs the worker on one thread; the wrapped D1
// future is polled there and never sent elsewhere.
#[expect(
    clippy::non_send_fields_in_send_ty,
    reason = "the wrapped D1 future stays on the single worker thread"
)]
unsafe impl<F> Send for SendFuture<F> {}

impl<F: Future> Future for SendFuture<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // SAFETY: `SendFuture` has no Drop impl and never moves `F` out; the
        // inner future is pinned in place for its whole lifetime.
        let inner = unsafe { self.map_unchecked_mut(|future| &mut future.0) };
        inner.poll(cx)
    }
}

fn send_future<F: Future>(future: F) -> impl Future<Output = F::Output> + Send {
    SendFuture(future)
}

impl Repository for RemoteRepository<'_> {
    type Error = StorageError;

    fn commit_parents(
        &self,
        commit: CommitId,
    ) -> impl Future<Output = Result<Vec<CommitId>, StorageError>> + Send {
        send_future(async move {
            let rows: Vec<ParentRow> = query_rows(
                self.db,
                "SELECT parent_hash FROM commit_parents \
             WHERE history_id = ?1 AND commit_hash = ?2 ORDER BY parent_hash",
                &[
                    D1Type::Blob(self.history_id.as_bytes()),
                    D1Type::Blob(&commit.0),
                ],
            )
            .await?;
            rows.into_iter()
                .map(|row| hash_from_vec(row.parent_hash).map(CommitId))
                .collect()
        })
    }

    fn lookup_chunk(
        &self,
        commit: CommitId,
        coord: &sekai_util::chunk_coord::ChunkCoord,
    ) -> impl Future<Output = Result<Option<CommitEntry>, StorageError>> + Send {
        send_future(async move { sekai_storage::tree::lookup_chunk(self, commit, coord).await })
    }

    fn lookup_commit(
        &self,
        id: CommitId,
    ) -> impl Future<Output = Result<Option<Commit>, StorageError>> + Send {
        send_future(async move {
            let row: Option<CommitDbRow> = self
                .db
                .prepare(
                    "SELECT commit_hash, created_at_ms, root_hash FROM commits \
                 WHERE history_id = ?1 AND commit_hash = ?2 LIMIT 1",
                )
                .bind_refs(&[
                    D1Type::Blob(self.history_id.as_bytes()),
                    D1Type::Blob(&id.0),
                ])
                .map_err(d1_error)?
                .first(None)
                .await
                .map_err(d1_error)?;
            let Some(row) = row else {
                return Ok(None);
            };
            let parents = self.commit_parents(id).await?;
            let root = RootHash::new(hash_from_vec(row.root_hash)?);
            let created_at_ms = u64::try_from(row.created_at_ms).map_err(|_| {
                StorageError::InvalidHistoryValue {
                    column: "created_at_ms",
                    value: row.created_at_ms,
                }
            })?;
            Ok(Some(Commit::new(id, created_at_ms, parents, root)))
        })
    }

    fn visit_commit_chunks<F>(
        &self,
        commit: CommitId,
        visit: F,
    ) -> impl Future<Output = Result<(), StorageError>> + Send
    where
        F: FnMut(&CommitEntry) -> bool + Send,
    {
        send_future(async move { sekai_storage::tree::visit_chunks(self, commit, visit).await })
    }

    fn read_root_node(
        &self,
        hash: RootHash,
    ) -> impl Future<Output = Result<RootNode, StorageError>> + Send {
        send_future(async move {
            let bytes = self
                .node_bytes(TreeTable::Root, *hash.as_bytes())
                .await?
                .ok_or_else(|| StorageError::MissingTree {
                    level: "root",
                    hash: hash.to_string(),
                })?;
            RootNode::decode(&bytes, hash).map_err(StorageError::from)
        })
    }

    fn read_dim_node(
        &self,
        hash: DimHash,
    ) -> impl Future<Output = Result<DimNode, StorageError>> + Send {
        send_future(async move {
            let bytes = self
                .node_bytes(TreeTable::Dim, *hash.as_bytes())
                .await?
                .ok_or_else(|| StorageError::MissingTree {
                    level: "dim",
                    hash: hash.to_string(),
                })?;
            DimNode::decode(&bytes, hash).map_err(StorageError::from)
        })
    }

    fn read_region_node(
        &self,
        hash: RegionHash,
    ) -> impl Future<Output = Result<RegionNode, StorageError>> + Send {
        send_future(async move {
            let bytes = self
                .node_bytes(TreeTable::Region, *hash.as_bytes())
                .await?
                .ok_or_else(|| StorageError::MissingTree {
                    level: "region",
                    hash: hash.to_string(),
                })?;
            RegionNode::decode(&bytes, hash).map_err(StorageError::from)
        })
    }

    fn read_dim_nodes(
        &self,
        hashes: &[DimHash],
    ) -> impl Future<Output = Result<Vec<DimNode>, StorageError>> + Send {
        send_future(async move {
            if hashes.is_empty() {
                return Ok(Vec::new());
            }
            let keys: Vec<Hash> = hashes.iter().map(|hash| *hash.as_bytes()).collect();
            let statements = hash_statements(&self.history_id, &keys, |count| {
                format!(
                    "SELECT hash, node FROM dim_tree WHERE history_id = ? AND hash IN ({})",
                    placeholders(count)
                )
            });
            let rows: Vec<NodeDbRow> = query_rows_batched(self.db, &statements).await?;
            let mut nodes: BTreeMap<Hash, Vec<u8>> = BTreeMap::new();
            for row in rows {
                nodes.insert(hash_from_vec(row.hash)?, row.node);
            }
            hashes
                .iter()
                .map(|hash| {
                    let bytes =
                        nodes
                            .get(hash.as_bytes())
                            .ok_or_else(|| StorageError::MissingTree {
                                level: "dim",
                                hash: hash.to_string(),
                            })?;
                    DimNode::decode(bytes, *hash).map_err(StorageError::from)
                })
                .collect()
        })
    }

    fn read_region_nodes(
        &self,
        hashes: &[RegionHash],
    ) -> impl Future<Output = Result<Vec<RegionNode>, StorageError>> + Send {
        send_future(async move {
            if hashes.is_empty() {
                return Ok(Vec::new());
            }
            let keys: Vec<Hash> = hashes.iter().map(|hash| *hash.as_bytes()).collect();
            let statements = hash_statements(&self.history_id, &keys, |count| {
                format!(
                    "SELECT hash, node FROM region_tree WHERE history_id = ? AND hash IN ({})",
                    placeholders(count)
                )
            });
            let rows: Vec<NodeDbRow> = query_rows_batched(self.db, &statements).await?;
            let mut nodes: BTreeMap<Hash, Vec<u8>> = BTreeMap::new();
            for row in rows {
                nodes.insert(hash_from_vec(row.hash)?, row.node);
            }
            hashes
                .iter()
                .map(|hash| {
                    let bytes =
                        nodes
                            .get(hash.as_bytes())
                            .ok_or_else(|| StorageError::MissingTree {
                                level: "region",
                                hash: hash.to_string(),
                            })?;
                    RegionNode::decode(bytes, *hash).map_err(StorageError::from)
                })
                .collect()
        })
    }

    fn receive_objects(
        &mut self,
        commits: &[Commit],
        nodes: &TreeNodes,
    ) -> impl Future<Output = Result<(), StorageError>> + Send {
        send_future(async move {
            for (hash, bytes) in &nodes.root {
                RootNode::decode(bytes, *hash).map_err(StorageError::from)?;
            }
            for (hash, bytes) in &nodes.dim {
                DimNode::decode(bytes, *hash).map_err(StorageError::from)?;
            }
            for (hash, bytes) in &nodes.region {
                RegionNode::decode(bytes, *hash).map_err(StorageError::from)?;
            }
            let mut known: BTreeSet<Hash> = BTreeSet::new();
            let mut needed_roots: BTreeSet<Hash> = BTreeSet::new();
            let mut external_parents: BTreeSet<Hash> = BTreeSet::new();
            let mut parent_statements = 0usize;
            for commit in commits {
                let derived = commit_hash(&commit.parents, commit.created_at_ms, commit.root);
                if derived != commit.id {
                    return Err(StorageError::CommitHashMismatch {
                        id: commit.id,
                        derived,
                    });
                }
                if !nodes.root.contains_key(&commit.root) {
                    needed_roots.insert(*commit.root.as_bytes());
                }
                for parent in &commit.parents {
                    if !known.contains(&parent.0) {
                        external_parents.insert(parent.0);
                    }
                }
                known.insert(commit.id.0);
                let unique_parents = commit
                    .parents
                    .iter()
                    .map(|parent| parent.0)
                    .collect::<BTreeSet<_>>()
                    .len();
                parent_statements = parent_statements.saturating_add(unique_parents);
            }

            let statements_required = nodes
                .root
                .len()
                .saturating_add(nodes.dim.len())
                .saturating_add(nodes.region.len())
                .saturating_add(commits.len())
                .saturating_add(parent_statements);
            if statements_required > MAX_PUSH_STATEMENTS {
                return Err(StorageError::BatchTooLarge {
                    statements: statements_required,
                    limit: MAX_PUSH_STATEMENTS,
                });
            }

            let stored_roots = self.tree_node_sizes(TreeTable::Root, &needed_roots).await?;
            let stored_parents = self.commits(&external_parents).await?;

            let mut known: BTreeSet<Hash> = BTreeSet::new();
            for commit in commits {
                let root = *commit.root.as_bytes();
                if !nodes.root.contains_key(&commit.root) && !stored_roots.contains_key(&root) {
                    return Err(StorageError::MissingTree {
                        level: "root",
                        hash: commit.root.to_string(),
                    });
                }
                for parent in &commit.parents {
                    if !known.contains(&parent.0) && !stored_parents.contains_key(&parent.0) {
                        return Err(StorageError::UnknownCommit { id: *parent });
                    }
                }
                known.insert(commit.id.0);
            }

            let history = self.history_id.as_bytes();
            let mut statements = Vec::new();
            for (hash, node) in &nodes.root {
                statements.push(prepare_push(
                    self.db,
                    INSERT_ROOT,
                    &[
                        PushBind::Blob(history),
                        PushBind::Blob(hash.as_bytes()),
                        PushBind::Blob(node),
                    ],
                )?);
            }
            for (hash, node) in &nodes.dim {
                statements.push(prepare_push(
                    self.db,
                    INSERT_DIM,
                    &[
                        PushBind::Blob(history),
                        PushBind::Blob(hash.as_bytes()),
                        PushBind::Blob(node),
                    ],
                )?);
            }
            for (hash, node) in &nodes.region {
                statements.push(prepare_push(
                    self.db,
                    INSERT_REGION,
                    &[
                        PushBind::Blob(history),
                        PushBind::Blob(hash.as_bytes()),
                        PushBind::Blob(node),
                    ],
                )?);
            }
            for commit in commits {
                let timestamp = i64::try_from(commit.created_at_ms)
                    .map_err(|_| d1_error("commit timestamp out of range"))?;
                statements.push(prepare_push(
                    self.db,
                    INSERT_COMMIT,
                    &[
                        PushBind::Blob(history),
                        PushBind::Blob(&commit.id.0),
                        PushBind::Int(timestamp),
                        PushBind::Blob(commit.root.as_bytes()),
                    ],
                )?);
                let mut parents = commit.parents.clone();
                parents.sort();
                parents.dedup();
                for parent in parents {
                    statements.push(prepare_push(
                        self.db,
                        INSERT_PARENT,
                        &[
                            PushBind::Blob(history),
                            PushBind::Blob(&commit.id.0),
                            PushBind::Blob(&parent.0),
                        ],
                    )?);
                }
            }
            if !statements.is_empty() {
                self.db.batch(statements).await.map_err(d1_error)?;
            }
            Ok(())
        })
    }

    fn lookup_ref(
        &self,
        name: &Ref,
    ) -> impl Future<Output = Result<Option<CommitRef>, StorageError>> + Send {
        send_future(async move {
            let full = name.full_name();
            let repository = self.repository_id()?;
            let row: Option<CommitHexRow> = self
                .db
                .prepare(
                    "SELECT lower(hex(commit_hash)) AS commit_hex FROM refs \
                 WHERE repository_id = ?1 AND name = ?2 LIMIT 1",
                )
                .bind_refs(&[D1Type::Blob(repository.as_bytes()), D1Type::Text(&full)])
                .map_err(d1_error)?
                .first(None)
                .await
                .map_err(d1_error)?;
            row.map(|row| {
                Ok(CommitRef::new(
                    name.clone(),
                    parse_hex_commit(&row.commit_hex)?,
                ))
            })
            .transpose()
        })
    }

    fn visit_refs<F>(&self, mut visit: F) -> impl Future<Output = Result<(), StorageError>> + Send
    where
        F: FnMut(&CommitRef) -> bool + Send,
    {
        send_future(async move {
            let repository = self.repository_id()?;
            let rows: Vec<RefDbRow> = query_rows(
                self.db,
                "SELECT name, commit_hash FROM refs \
             WHERE repository_id = ?1 ORDER BY name COLLATE BINARY",
                &[D1Type::Blob(repository.as_bytes())],
            )
            .await?;
            for row in rows {
                let name = Ref::from_full(&row.name).map_err(|_| StorageError::InvalidRefName {
                    name: row.name.clone(),
                })?;
                let commit = CommitId(hash_from_vec(row.commit_hash)?);
                if !visit(&CommitRef::new(name, commit)) {
                    break;
                }
            }
            Ok(())
        })
    }
}

impl BlobStore for RemoteRepository<'_> {
    type Error = StorageError;

    fn contains(
        &self,
        hash: &ChunkHash,
    ) -> impl Future<Output = Result<bool, StorageError>> + Send {
        send_future(async move {
            let row: Option<PresentRow> = self
                .db
                .prepare(
                    "SELECT 1 AS present FROM blobs \
                 WHERE history_id = ?1 AND hash = ?2 LIMIT 1",
                )
                .bind_refs(&[
                    D1Type::Blob(self.history_id.as_bytes()),
                    D1Type::Blob(hash.as_bytes()),
                ])
                .map_err(d1_error)?
                .first(None)
                .await
                .map_err(d1_error)?;
            Ok(row.is_some())
        })
    }

    fn contains_batch(
        &self,
        hashes: &[ChunkHash],
    ) -> impl Future<Output = Result<Vec<bool>, StorageError>> + Send {
        send_future(async move {
            if hashes.is_empty() {
                return Ok(Vec::new());
            }
            let requested: BTreeSet<Hash> = hashes.iter().map(|hash| *hash.as_bytes()).collect();
            let present = self.blobs_exist(&requested).await?;
            Ok(hashes
                .iter()
                .map(|hash| present.contains(hash.as_bytes()))
                .collect())
        })
    }

    fn put(
        &mut self,
        hash: &ChunkHash,
        payload: &[u8],
    ) -> impl Future<Output = Result<bool, StorageError>> + Send {
        send_future(async move {
            let result = self
                .db
                .prepare(INSERT_BLOB)
                .bind_refs(&[
                    D1Type::Blob(self.history_id.as_bytes()),
                    D1Type::Blob(hash.as_bytes()),
                    D1Type::Blob(payload),
                ])
                .map_err(d1_error)?
                .run()
                .await
                .map_err(d1_error)?;
            Ok(result
                .meta()
                .map_err(d1_error)?
                .and_then(|meta| meta.changes)
                .is_some_and(|changes| changes > 0))
        })
    }

    fn put_batch(
        &mut self,
        writes: Vec<(ChunkHash, Vec<u8>)>,
    ) -> impl Future<Output = Result<usize, StorageError>> + Send {
        send_future(async move {
            if writes.is_empty() {
                return Ok(0);
            }
            let mut inserted = 0usize;
            for chunk in writes.chunks(STATEMENT_BATCH) {
                let mut statements = Vec::with_capacity(chunk.len());
                for (hash, payload) in chunk {
                    statements.push(
                        self.db
                            .prepare(INSERT_BLOB)
                            .bind_refs(&[
                                D1Type::Blob(self.history_id.as_bytes()),
                                D1Type::Blob(hash.as_bytes()),
                                D1Type::Blob(payload),
                            ])
                            .map_err(d1_error)?,
                    );
                }
                for result in self.db.batch(statements).await.map_err(d1_error)? {
                    inserted += result
                        .meta()
                        .map_err(d1_error)?
                        .and_then(|meta| meta.changes)
                        .unwrap_or(0);
                }
            }
            Ok(inserted)
        })
    }

    fn sync(&mut self) -> impl Future<Output = Result<(), StorageError>> + Send {
        send_future(async move {
            // D1 executes each statement (and batch) durably before returning;
            // there is no pending write log to flush.
            Ok(())
        })
    }

    fn fetch_into(
        &self,
        hash: &ChunkHash,
        out: &mut Vec<u8>,
    ) -> impl Future<Output = Result<(), StorageError>> + Send {
        send_future(async move {
            let row: Option<BlobPayloadRow> = self
                .db
                .prepare(
                    "SELECT payload FROM blobs \
                 WHERE history_id = ?1 AND hash = ?2 LIMIT 1",
                )
                .bind_refs(&[
                    D1Type::Blob(self.history_id.as_bytes()),
                    D1Type::Blob(hash.as_bytes()),
                ])
                .map_err(d1_error)?
                .first(None)
                .await
                .map_err(d1_error)?;
            out.clear();
            let row = row.ok_or(StorageError::BlobMissing { hex: *hash })?;
            out.extend_from_slice(&row.payload);
            Ok(())
        })
    }

    fn visit_blobs<F>(&self, mut visit: F) -> impl Future<Output = Result<(), StorageError>> + Send
    where
        F: FnMut(&ChunkHash) -> bool + Send,
    {
        send_future(async move {
            let rows: Vec<HashRow> = query_rows(
                self.db,
                "SELECT hash FROM blobs WHERE history_id = ?1 ORDER BY hash",
                &[D1Type::Blob(self.history_id.as_bytes())],
            )
            .await?;
            for row in rows {
                let hash = ChunkHash::new(hash_from_vec(row.hash)?);
                if !visit(&hash) {
                    break;
                }
            }
            Ok(())
        })
    }
}

#[derive(Deserialize)]
struct BlobPayloadRow {
    payload: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implements_shared_repository_and_blob_boundaries() {
        fn assert_repository<R: Repository>() {}
        fn assert_blob_store<B: BlobStore>() {}
        assert_repository::<RemoteRepository<'static>>();
        assert_blob_store::<RemoteRepository<'static>>();
    }
}
