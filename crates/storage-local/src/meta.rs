//! SQLite commit metadata: the history graph, snapshot trees, and the
//! derived region-image cache.
//!
//! Recording a commit uses one transaction; blob durability is established
//! before the metadata commit by the caller. The pool has one connection.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sekai_storage::{
    DimNode, MetaStore, RegionNode, Repository, RootNode, StorageError, TreeNodes, commit_hash,
    io_error,
};
use sekai_util::{
    ApplyOutcome, Commit, CommitEntry, CommitId, CommitRef, DimHash, Dimension, McaHash,
    NamedScope, Rect, Ref, RefKind, RefName, RegionHash, Remote, RemoteName, RepoAddress, RootHash,
    ScopeName, chunk_coord::ChunkCoord, error::NamedScopeError, worktree::Head,
};
use sqlx::Row as _;
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous,
};

use crate::worktree::store_key;

const SCHEMA: &str = include_str!("../schema/sqlite.sql");

/// Map a backend failure into the shared storage error.
fn db_err(source: sqlx::Error) -> StorageError {
    StorageError::backend("sqlite", source)
}

/// SQLite-backed commit metadata: the history graph and snapshot trees.
///
/// Opened from one worktree, whose HEAD new commits land on: the linked
/// worktree of the absolute store link in `link`, or the store's own
/// (main) worktree when `link` is `None`.
#[derive(Debug, Clone)]
pub struct SqliteMeta {
    pool: SqlitePool,
    link: Option<PathBuf>,
}

/// One `worktrees` row: the key of a linked worktree's store link
/// ([`store_key`]), or `None` for the store's own (main) worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorktreeRow {
    pub(crate) link: Option<String>,
    pub(crate) head: Head,
}

/// How long a connect keeps retrying `SQLITE_BUSY`, matching sqlx's
/// default `busy_timeout`.
const CONNECT_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Connect the single-connection pool.
///
/// Switching a fresh database into WAL needs an exclusive lock that
/// SQLite's busy handler cannot wait on, so a connect racing another
/// opener's switch fails with `SQLITE_BUSY` at once. Retry it as long as
/// `busy_timeout` would have waited. Extended codes (`SQLITE_BUSY_RECOVERY`
/// while another opener replays the WAL, ...) share the primary code in
/// their low byte.
async fn connect_pool(options: SqliteConnectOptions) -> Result<SqlitePool, sqlx::Error> {
    const SQLITE_BUSY: i32 = 5;
    let is_busy = |err: &dyn sqlx::error::DatabaseError| {
        err.code()
            .and_then(|code| code.parse::<i32>().ok())
            .is_some_and(|code| code & 0xff == SQLITE_BUSY)
    };
    let deadline = Instant::now() + CONNECT_BUSY_TIMEOUT;
    loop {
        match SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await
        {
            Err(sqlx::Error::Database(err)) if is_busy(&*err) && Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            connected => return connected,
        }
    }
}

async fn has_schema<'c>(executor: impl sqlx::SqliteExecutor<'c>) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table')")
        .fetch_one(executor)
        .await
}

impl SqliteMeta {
    /// Open the database at `path` from the worktree of the store link
    /// `link`, or from the store's own worktree when `link` is `None`,
    /// creating the schema when missing.
    ///
    /// The parent directory must already exist; this type never creates it
    /// (directory layout is the store's concern). Opening while another
    /// opener creates the schema waits for it, up to the busy timeout.
    ///
    /// The worktree is the one whose HEAD new commits land on. A link is
    /// made absolute here, against the working directory of the open,
    /// and keyed the way worktree rows are only when HEAD is read: a link
    /// that cannot be a key (not UTF-8) still serves every read that
    /// never needs HEAD. The worktree need not be registered yet either.
    pub(crate) async fn open(
        path: impl AsRef<Path>,
        link: Option<PathBuf>,
    ) -> Result<Self, StorageError> {
        let link = link
            .map(|link| {
                std::path::absolute(&link)
                    .map_err(|source| io_error(link.display().to_string(), source))
            })
            .transpose()?;
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .foreign_keys(true);
        let pool = connect_pool(options).await.map_err(db_err)?;
        if !has_schema(&pool).await.map_err(db_err)? {
            let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(db_err)?;
            if !has_schema(&mut *tx).await.map_err(db_err)? {
                sqlx::query(SCHEMA)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
            }
            tx.commit().await.map_err(db_err)?;
        }
        Ok(Self { pool, link })
    }

    /// Record a whole commit atomically; returns its new ID.
    ///
    /// Blobs must already be flushed to the blob store before calling.
    pub async fn apply_commit(
        &mut self,
        created_at_ms: u64,
        parents: &[CommitId],
        entries: &[CommitEntry],
    ) -> Result<CommitId, StorageError> {
        Ok(self
            .apply_commit_incremental(created_at_ms, parents, entries)
            .await?
            .id)
    }

    /// Parent edges of every commit, grouped by child.
    ///
    /// The graph is small (one edge per commit in a linear history), so
    /// reading it whole beats a query per commit.
    async fn parent_map(&self) -> Result<BTreeMap<CommitId, Vec<CommitId>>, StorageError> {
        let rows = sqlx::query(
            "SELECT child_id, parent_id FROM commit_parents ORDER BY child_id, parent_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let mut map: BTreeMap<CommitId, Vec<CommitId>> = BTreeMap::new();
        for row in &rows {
            let child = commit_id_from_blob(row.try_get("child_id").map_err(db_err)?)?;
            let parent = commit_id_from_blob(row.try_get("parent_id").map_err(db_err)?)?;
            map.entry(child).or_default().push(parent);
        }
        Ok(map)
    }

    /// The row key of the worktree this handle was opened from.
    fn opened_key(&self) -> Result<Option<String>, StorageError> {
        self.link.as_deref().map(store_key).transpose()
    }

    /// Record a linked worktree under `path`, the key `store_key`
    /// produced.
    pub(crate) async fn add_worktree(&self, path: &str, head: Head) -> Result<(), StorageError> {
        let (head_ref, head_commit) = match &head {
            Head::Branch(branch) => (Some(Ref::branch(branch.clone()).full_name()), None),
            Head::Detached(commit) => (None, Some(commit_param(*commit))),
        };
        sqlx::query("INSERT INTO worktrees (path, head_ref, head_commit) VALUES (?, ?, ?)")
            .bind(path)
            .bind(head_ref)
            .bind(head_commit)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// Delete the linked worktree row keyed by `path`, the key
    /// `store_key` produced. Rolls back an `add_worktree` whose store
    /// link could not be written; an absent key is a no-op.
    pub(crate) async fn remove_worktree(&self, path: &str) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM worktrees WHERE path = ?")
            .bind(path)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// Register the store's own worktree at init, with HEAD unborn on
    /// the default branch. A re-init keeps the existing row and its HEAD,
    /// so initializing again never moves it.
    pub(crate) async fn init_worktree(&self) -> Result<(), StorageError> {
        sqlx::query(
            "INSERT INTO worktrees (path, head_ref, head_commit) VALUES (NULL, ?, NULL)
             ON CONFLICT DO NOTHING",
        )
        .bind(Ref::branch(RefName::default_branch()).full_name())
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// Every worktree row: the main one first (SQLite orders `NULL`
    /// first), then the linked ones in byte-wise key order.
    pub(crate) async fn worktrees(&self) -> Result<Vec<WorktreeRow>, StorageError> {
        let rows = sqlx::query(
            "SELECT path, head_ref, head_commit FROM worktrees ORDER BY path COLLATE BINARY",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        rows.iter().map(decode_worktree).collect()
    }
}

/// Fallible `i64` -> `i32` narrowing for SQLite integer columns.
fn i64_to_i32(value: i64, column: &'static str) -> Result<i32, StorageError> {
    i32::try_from(value).map_err(|_| StorageError::InvalidHistoryValue { column, value })
}

/// Fallible `i64` -> `u64` widening for SQLite timestamp/size columns.
fn i64_to_u64(value: i64, column: &'static str) -> Result<u64, StorageError> {
    u64::try_from(value).map_err(|_| StorageError::InvalidHistoryValue { column, value })
}

/// Decode a 32-byte commit-ID BLOB.
fn commit_id_from_blob(bytes: Vec<u8>) -> Result<CommitId, StorageError> {
    hash32(bytes).map(CommitId)
}

/// Read an `i32` column with a loud error on out-of-range values.
fn i32_col(row: &sqlx::sqlite::SqliteRow, column: &'static str) -> Result<i32, StorageError> {
    let value: i64 = row.try_get(column).map_err(db_err)?;
    i64_to_i32(value, column)
}

/// Read a 32-byte hash column.
fn hash32(bytes: Vec<u8>) -> Result<[u8; 32], StorageError> {
    bytes
        .try_into()
        .map_err(|bytes: Vec<u8>| StorageError::InvalidHashLength { len: bytes.len() })
}

/// Decode a 32-byte root hash BLOB.
fn root_hash_from_blob(bytes: Vec<u8>) -> Result<RootHash, StorageError> {
    hash32(bytes).map(RootHash::new)
}

/// Map a tree codec failure into the storage error surface.
const fn tree_err(err: sekai_storage::TreeError) -> StorageError {
    match err {
        sekai_storage::TreeError::UnknownKind { kind } => StorageError::UnknownRegionKind { kind },
        other => StorageError::Tree(other),
    }
}

/// Read a millisecond timestamp column.
fn millis_col(row: &sqlx::sqlite::SqliteRow, column: &'static str) -> Result<u64, StorageError> {
    let value: i64 = row.try_get(column).map_err(db_err)?;
    i64_to_u64(value, column)
}

/// Decode one `refs` row. Stored names always re-validate: anything
/// else is corruption, never silent reinterpretation.
fn decode_ref(row: &sqlx::sqlite::SqliteRow) -> Result<CommitRef, StorageError> {
    let name_raw: String = row.try_get("name").map_err(db_err)?;
    let name =
        Ref::from_full(&name_raw).map_err(|_| StorageError::InvalidRefName { name: name_raw })?;
    let commit = commit_id_from_blob(row.try_get("commit_id").map_err(db_err)?)?;
    Ok(CommitRef::new(name, commit))
}

/// Decode a stored `head_ref`, which must name a branch. Stored names
/// always re-validate: anything else is corruption, never silent
/// reinterpretation.
fn branch_from_column(raw: String) -> Result<RefName, StorageError> {
    match Ref::from_full(&raw) {
        Ok(Ref {
            kind: RefKind::Branch,
            name,
        }) => Ok(name),
        _ => Err(StorageError::InvalidRefName { name: raw }),
    }
}

/// Decode one `worktrees` row.
fn decode_worktree(row: &sqlx::sqlite::SqliteRow) -> Result<WorktreeRow, StorageError> {
    let link: Option<String> = row.try_get("path").map_err(db_err)?;
    let head_ref: Option<String> = row.try_get("head_ref").map_err(db_err)?;
    let head_commit: Option<Vec<u8>> = row.try_get("head_commit").map_err(db_err)?;
    // The CHECK constraint keeps exactly one of the two columns set.
    let head = match (head_ref, head_commit) {
        (Some(branch), None) => Head::Branch(branch_from_column(branch)?),
        (None, Some(commit)) => Head::Detached(commit_id_from_blob(commit)?),
        _ => {
            return Err(StorageError::backend(
                "worktree",
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(
                        "{} has a corrupt HEAD row",
                        link.as_deref().map_or_else(
                            || "the main worktree".to_owned(),
                            |link| format!("worktree {link}")
                        )
                    ),
                ),
            ));
        }
    };
    Ok(WorktreeRow { link, head })
}

/// The HEAD of the worktree keyed by `link` (`None` for the main one),
/// read in `executor`'s snapshot. A link no worktree carries is a store
/// opened from somewhere it does not know; init always registers the main
/// worktree, so its absence is corruption.
async fn read_head<'c>(
    executor: impl sqlx::SqliteExecutor<'c>,
    link: Option<&str>,
) -> Result<Head, StorageError> {
    // `IS` matches `NULL` to `NULL`, so one query serves both kinds.
    let row = sqlx::query("SELECT path, head_ref, head_commit FROM worktrees WHERE path IS ?")
        .bind(link)
        .fetch_optional(executor)
        .await
        .map_err(db_err)?;
    let Some(row) = row else {
        return Err(link.map_or_else(
            || {
                StorageError::backend(
                    "worktree",
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "the store has no main worktree row",
                    ),
                )
            },
            |link| StorageError::UnknownWorktree {
                location: link.to_owned(),
            },
        ));
    };
    decode_worktree(&row).map(|worktree| worktree.head)
}

/// Whether some worktree's HEAD names `name`, born or unborn, in
/// `executor`'s snapshot.
async fn is_checked_out<'c>(
    executor: impl sqlx::SqliteExecutor<'c>,
    name: &Ref,
) -> Result<bool, StorageError> {
    let held: Option<i64> = sqlx::query_scalar("SELECT 1 FROM worktrees WHERE head_ref = ?")
        .bind(name.full_name())
        .fetch_optional(executor)
        .await
        .map_err(db_err)?;
    Ok(held.is_some())
}

/// Fail when some worktree's HEAD names `name`, born or unborn: only
/// a commit moves the branch a HEAD names, and creating an unborn one
/// would move its HEAD.
async fn ensure_not_checked_out<'c>(
    executor: impl sqlx::SqliteExecutor<'c>,
    name: &Ref,
) -> Result<(), StorageError> {
    if is_checked_out(executor, name).await? {
        Err(StorageError::BranchCheckedOut { name: name.clone() })
    } else {
        Ok(())
    }
}

/// One scope's columns, gathered from its joined area rows.
struct ScopeColumns {
    created_at_ms: u64,
    areas: Vec<(Dimension, Rect)>,
}

/// Group rows of [`SCOPE_QUERY`] by scope name. The map iterates in
/// byte-wise name order, the order `ScopeName` compares by.
fn group_scope_rows(
    rows: &[sqlx::sqlite::SqliteRow],
) -> Result<BTreeMap<String, ScopeColumns>, StorageError> {
    let mut grouped = BTreeMap::new();
    for row in rows {
        let name: String = row.try_get("name").map_err(db_err)?;
        let columns = match grouped.entry(name) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(ScopeColumns {
                created_at_ms: millis_col(row, "created_at_ms")?,
                areas: Vec::new(),
            }),
        };
        // The LEFT JOIN yields one all-NULL area for a scope without rows.
        let dim: Option<i64> = row.try_get("dim").map_err(db_err)?;
        if let Some(dim) = dim {
            columns.areas.push((
                Dimension::new(i64_to_i32(dim, "dim")?),
                Rect::new(
                    i32_col(row, "x0")?,
                    i32_col(row, "z0")?,
                    i32_col(row, "x1")?,
                    i32_col(row, "z1")?,
                ),
            ));
        }
    }
    Ok(grouped)
}

/// Decode one grouped scope. Stored names re-validate and a scope must
/// hold an area: anything else is corruption, never silent
/// reinterpretation.
fn decode_scope(name: String, columns: ScopeColumns) -> Result<NamedScope, StorageError> {
    let Ok(parsed) = ScopeName::parse(&name) else {
        return Err(StorageError::InvalidScopeName { name });
    };
    NamedScope::new(parsed, columns.areas, columns.created_at_ms)
        .map_err(|NamedScopeError::NoAreas| StorageError::EmptyScope { name })
}

/// Decode one `remotes` row. Stored names and repository addresses always
/// re-validate: anything else is corruption, never silent
/// reinterpretation.
fn decode_remote(row: &sqlx::sqlite::SqliteRow) -> Result<Remote, StorageError> {
    let name_raw: String = row.try_get("name").map_err(db_err)?;
    let name = RemoteName::parse(&name_raw)
        .map_err(|_| StorageError::InvalidRemoteName { name: name_raw })?;
    let repo_raw: String = row.try_get("repo").map_err(db_err)?;
    let repo = RepoAddress::parse(&repo_raw)
        .map_err(|_| StorageError::InvalidRepoAddress { address: repo_raw })?;
    let base_uri: String = row.try_get("base_uri").map_err(db_err)?;
    Ok(Remote::new(name, repo, base_uri))
}

/// Every scope with its areas, one row per area. A single statement reads
/// one snapshot, so a concurrent replacement is seen whole or not at all.
const SCOPE_QUERY: &str = "SELECT scopes.name, scopes.created_at_ms,
            scope_areas.dim, scope_areas.x0, scope_areas.z0, scope_areas.x1, scope_areas.z1
     FROM scopes LEFT JOIN scope_areas ON scope_areas.scope = scopes.id";

/// `CommitId` as a BLOB bind parameter.
fn commit_param(id: CommitId) -> Vec<u8> {
    id.0.to_vec()
}

/// Millis as an `INTEGER` parameter. Genuinely fallible: callers compute the
/// clock, so an absurd value is their bug, surfaced loudly.
fn millis_param(ms: u64) -> Result<i64, StorageError> {
    i64::try_from(ms).map_err(|_| StorageError::InvalidTimestamp(ms))
}

/// Decode one `commits` row.
fn decode_commit(
    row: &sqlx::sqlite::SqliteRow,
    parents: &[CommitId],
) -> Result<Commit, StorageError> {
    let id: Vec<u8> = row.try_get("id").map_err(db_err)?;
    let root: Vec<u8> = row.try_get("root_hash").map_err(db_err)?;
    Ok(Commit::new(
        commit_id_from_blob(id)?,
        millis_col(row, "created_at_ms")?,
        parents.to_vec(),
        root_hash_from_blob(root)?,
    ))
}

/// Fail with `UnknownCommit` when `id` is not stored.
///
/// A ref naming a missing commit is corruption, not a ref operation:
/// checking first reports it as such instead of the foreign-key violation
/// the write would raise. Dropping `tx` on the error path rolls it back.
async fn check_commit_exists(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: CommitId,
) -> Result<(), StorageError> {
    let found: Option<i64> = sqlx::query_scalar("SELECT 1 FROM commits WHERE id = ?")
        .bind(commit_param(id))
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?;
    found.map(drop).ok_or(StorageError::UnknownCommit { id })
}

/// Insert a commit row and the edges naming its parents.
///
/// Every parent must exist and none of them may be the commit itself; a
/// parent listed twice is recorded once. The checks run in the
/// transaction, so a rejected commit leaves nothing behind. An identical
/// commit (same hash) is idempotent: its row and edges already exist, and
/// `inserted` reports `false`.
async fn insert_commit(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: CommitId,
    created_at_ms: u64,
    parents: &[CommitId],
    root: RootHash,
) -> Result<(i64, bool), StorageError> {
    // One query for the whole list, so a merge does not cost a round
    // trip per parent.
    let existing: BTreeSet<CommitId> = if parents.is_empty() {
        BTreeSet::new()
    } else {
        let mut qb = sqlx::QueryBuilder::new("SELECT id FROM commits WHERE id IN (");
        let mut separated = qb.separated(", ");
        for parent in parents {
            separated.push_bind(commit_param(*parent));
        }
        separated.push_unseparated(")");
        qb.build_query_scalar()
            .fetch_all(&mut **tx)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(commit_id_from_blob)
            .collect::<Result<_, _>>()?
    };
    for parent in parents {
        if !existing.contains(parent) {
            return Err(StorageError::UnknownCommit { id: *parent });
        }
    }
    let inserted = sqlx::query(
        "INSERT OR IGNORE INTO commits (id, created_at_ms, root_hash) VALUES (?, ?, ?)",
    )
    .bind(commit_param(id))
    .bind(millis_param(created_at_ms)?)
    .bind(&root.as_bytes()[..])
    .execute(&mut **tx)
    .await
    .map_err(db_err)?
    .rows_affected()
        > 0;
    let seq: i64 = sqlx::query_scalar("SELECT seq FROM commits WHERE id = ?")
        .bind(commit_param(id))
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?;
    for parent in parents {
        sqlx::query("INSERT OR IGNORE INTO commit_parents (child_id, parent_id) VALUES (?, ?)")
            .bind(commit_param(id))
            .bind(commit_param(*parent))
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
    }
    Ok((seq, inserted))
}

/// Rows per bulk node insert.
///
/// Each row binds two parameters and SQLite caps a statement's parameter
/// count (32766 by default), so large inserts bind in batches. Every batch
/// is one round trip to sqlx's SQLite worker thread, which costs far more
/// than SQLite's own insert.
const NODE_INSERT_BATCH: usize = 1024;

/// Rows per bulk region-cache insert.
///
/// Each row binds two parameters and SQLite caps a statement's parameter
/// count (32766 by default), so large batches bind in chunks. All chunks
/// run in one transaction, so one update pass pays one durable commit.
const CACHE_INSERT_BATCH: usize = 1024;

/// Insert tree nodes children-first, ignoring hashes the store already has.
async fn insert_tree_nodes(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    nodes: &TreeNodes,
) -> Result<(), StorageError> {
    insert_node_rows(
        tx,
        "INSERT OR IGNORE INTO region_tree (hash, node) ",
        &nodes.region,
        RegionHash::as_bytes,
    )
    .await?;
    insert_node_rows(
        tx,
        "INSERT OR IGNORE INTO dim_tree (hash, node) ",
        &nodes.dim,
        DimHash::as_bytes,
    )
    .await?;
    insert_node_rows(
        tx,
        "INSERT OR IGNORE INTO root_tree (hash, node) ",
        &nodes.root,
        RootHash::as_bytes,
    )
    .await?;
    Ok(())
}

/// Insert one table's nodes in `NODE_INSERT_BATCH`-row statements.
async fn insert_node_rows<H: Ord>(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    prefix: &'static str,
    nodes: &BTreeMap<H, Vec<u8>>,
    key: fn(&H) -> &[u8; 32],
) -> Result<(), StorageError> {
    let mut insert = sqlx::QueryBuilder::new(prefix);
    let mut rows = nodes.iter().peekable();
    while rows.peek().is_some() {
        insert.reset().push_values(
            rows.by_ref().take(NODE_INSERT_BATCH),
            |mut row, (hash, node)| {
                row.push_bind(&key(hash)[..]).push_bind(node);
            },
        );
        insert.build().execute(&mut **tx).await.map_err(db_err)?;
    }
    Ok(())
}

/// Hashes per bulk node read.
///
/// Each hash binds one parameter and SQLite caps a statement's parameter
/// count (32766 by default), so large reads bind in batches. Every batch
/// is one round trip to sqlx's SQLite worker thread, which costs far more
/// than SQLite's own lookup.
const NODE_READ_BATCH: usize = 1024;

/// The tree table a node read targets. An enum keeps an unknown table
/// unrepresentable: no string fallback can quietly read the wrong level.
#[derive(Clone, Copy)]
enum TreeTable {
    Root,
    Dim,
    Region,
}

impl TreeTable {
    const fn select_node(self) -> &'static str {
        match self {
            Self::Root => "SELECT node FROM root_tree WHERE hash = ?",
            Self::Dim => "SELECT node FROM dim_tree WHERE hash = ?",
            Self::Region => "SELECT node FROM region_tree WHERE hash = ?",
        }
    }

    const fn select_nodes(self) -> &'static str {
        match self {
            Self::Root => "SELECT hash, node FROM root_tree WHERE hash IN (",
            Self::Dim => "SELECT hash, node FROM dim_tree WHERE hash IN (",
            Self::Region => "SELECT hash, node FROM region_tree WHERE hash IN (",
        }
    }
}

impl SqliteMeta {
    async fn node_bytes(
        &self,
        table: TreeTable,
        hash: &[u8; 32],
    ) -> Result<Option<Vec<u8>>, StorageError> {
        sqlx::query(table.select_node())
            .bind(&hash[..])
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .map(|row| row.try_get("node").map_err(db_err))
            .transpose()
    }

    /// Fetch many nodes by hash, one `IN (...)` query per batch.
    async fn node_bytes_many(
        &self,
        table: TreeTable,
        hashes: &[[u8; 32]],
    ) -> Result<BTreeMap<[u8; 32], Vec<u8>>, StorageError> {
        let select = table.select_nodes();
        let mut nodes = BTreeMap::new();
        for batch in hashes.chunks(NODE_READ_BATCH) {
            let mut query = sqlx::QueryBuilder::new(select);
            let mut separated = query.separated(", ");
            for hash in batch {
                separated.push_bind(&hash[..]);
            }
            separated.push_unseparated(")");
            let rows = query.build().fetch_all(&self.pool).await.map_err(db_err)?;
            for row in &rows {
                let hash: Vec<u8> = row.try_get("hash").map_err(db_err)?;
                let node: Vec<u8> = row.try_get("node").map_err(db_err)?;
                nodes.insert(hash32(hash)?, node);
            }
        }
        Ok(nodes)
    }
}
impl sekai_storage::Repository for SqliteMeta {
    type Error = StorageError;

    async fn commit_parents(&self, commit: CommitId) -> Result<Vec<CommitId>, StorageError> {
        let rows = sqlx::query(
            "SELECT parent_id FROM commit_parents WHERE child_id = ? ORDER BY parent_id",
        )
        .bind(commit_param(commit))
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        rows.iter()
            .map(|row| commit_id_from_blob(row.try_get("parent_id").map_err(db_err)?))
            .collect()
    }

    async fn lookup_chunk(
        &self,
        commit: CommitId,
        coord: &ChunkCoord,
    ) -> Result<Option<CommitEntry>, StorageError> {
        sekai_storage::tree::lookup_chunk(self, commit, coord).await
    }

    async fn visit_commit_chunks<F>(&self, commit: CommitId, visit: F) -> Result<(), StorageError>
    where
        F: FnMut(&CommitEntry) -> bool + Send,
    {
        sekai_storage::tree::visit_chunks(self, commit, visit).await
    }

    async fn read_root_node(&self, hash: RootHash) -> Result<RootNode, StorageError> {
        let bytes = self
            .node_bytes(TreeTable::Root, hash.as_bytes())
            .await?
            .ok_or_else(|| StorageError::MissingTree {
                level: "root",
                hash: hash.to_string(),
            })?;
        RootNode::decode(&bytes, hash).map_err(tree_err)
    }

    async fn read_dim_node(&self, hash: DimHash) -> Result<DimNode, StorageError> {
        let bytes = self
            .node_bytes(TreeTable::Dim, hash.as_bytes())
            .await?
            .ok_or_else(|| StorageError::MissingTree {
                level: "dim",
                hash: hash.to_string(),
            })?;
        DimNode::decode(&bytes, hash).map_err(tree_err)
    }

    async fn read_region_node(&self, hash: RegionHash) -> Result<RegionNode, StorageError> {
        let bytes = self
            .node_bytes(TreeTable::Region, hash.as_bytes())
            .await?
            .ok_or_else(|| StorageError::MissingTree {
                level: "region",
                hash: hash.to_string(),
            })?;
        RegionNode::decode(&bytes, hash).map_err(tree_err)
    }

    async fn read_dim_nodes(&self, hashes: &[DimHash]) -> Result<Vec<DimNode>, StorageError> {
        let keys: Vec<[u8; 32]> = hashes.iter().map(|hash| *hash.as_bytes()).collect();
        let nodes = self.node_bytes_many(TreeTable::Dim, &keys).await?;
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
                DimNode::decode(bytes, *hash).map_err(tree_err)
            })
            .collect()
    }

    async fn read_region_nodes(
        &self,
        hashes: &[RegionHash],
    ) -> Result<Vec<RegionNode>, StorageError> {
        let keys: Vec<[u8; 32]> = hashes.iter().map(|hash| *hash.as_bytes()).collect();
        let nodes = self.node_bytes_many(TreeTable::Region, &keys).await?;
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
                RegionNode::decode(bytes, *hash).map_err(tree_err)
            })
            .collect()
    }

    async fn lookup_commit(&self, id: CommitId) -> Result<Option<Commit>, StorageError> {
        let row = sqlx::query("SELECT id, created_at_ms, root_hash FROM commits WHERE id = ?")
            .bind(commit_param(id))
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let parents = self.commit_parents(id).await?;
        Ok(Some(decode_commit(&row, &parents)?))
    }

    async fn receive_objects(
        &mut self,
        commits: &[Commit],
        nodes: &TreeNodes,
    ) -> Result<(), StorageError> {
        // Validate every node before opening the transaction, so a corrupt
        // stream fails without leaving any row behind.
        for (hash, bytes) in &nodes.root {
            RootNode::decode(bytes, *hash).map_err(tree_err)?;
        }
        for (hash, bytes) in &nodes.dim {
            DimNode::decode(bytes, *hash).map_err(tree_err)?;
        }
        for (hash, bytes) in &nodes.region {
            RegionNode::decode(bytes, *hash).map_err(tree_err)?;
        }
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        insert_tree_nodes(&mut tx, nodes).await?;
        for commit in commits {
            let derived = commit_hash(&commit.parents, commit.created_at_ms, commit.root);
            if derived != commit.id {
                return Err(StorageError::CommitHashMismatch {
                    id: commit.id,
                    derived,
                });
            }
            if !nodes.root.contains_key(&commit.root) {
                let present: Option<i64> =
                    sqlx::query_scalar("SELECT 1 FROM root_tree WHERE hash = ?")
                        .bind(&commit.root.as_bytes()[..])
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(db_err)?;
                if present.is_none() {
                    return Err(StorageError::MissingTree {
                        level: "root",
                        hash: commit.root.to_string(),
                    });
                }
            }
            insert_commit(
                &mut tx,
                commit.id,
                commit.created_at_ms,
                &commit.parents,
                commit.root,
            )
            .await?;
        }
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    async fn lookup_ref(&self, name: &Ref) -> Result<Option<CommitRef>, StorageError> {
        let row = sqlx::query("SELECT name, commit_id FROM refs WHERE name = ?")
            .bind(name.full_name())
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?;
        row.map(|row| decode_ref(&row)).transpose()
    }

    async fn visit_refs<F>(&self, mut visit: F) -> Result<(), StorageError>
    where
        F: FnMut(&CommitRef) -> bool + Send,
    {
        let rows = sqlx::query("SELECT name, commit_id FROM refs ORDER BY name COLLATE BINARY")
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
        for row in &rows {
            if !visit(&decode_ref(row)?) {
                break;
            }
        }
        Ok(())
    }
}

impl sekai_storage::MetaStore for SqliteMeta {
    async fn create_commit(
        &mut self,
        created_at_ms: u64,
        parents: &[CommitId],
    ) -> Result<CommitId, StorageError> {
        // No snapshot changes: continue the lowest-hash parent's tree, or
        // start with the canonical empty root.
        let mut canonical_parents = parents.to_vec();
        canonical_parents.sort();
        canonical_parents.dedup();
        let parent_root = match canonical_parents.first() {
            Some(parent) => sqlx::query_scalar("SELECT root_hash FROM commits WHERE id = ?")
                .bind(commit_param(*parent))
                .fetch_optional(&self.pool)
                .await
                .map_err(db_err)?
                .map(root_hash_from_blob)
                .transpose()?,
            None => None,
        };
        let (root, nodes) = parent_root.map_or_else(sekai_storage::tree::empty_tree, |root| {
            (root, TreeNodes::default())
        });
        let id = commit_hash(parents, created_at_ms, root);
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        insert_tree_nodes(&mut tx, &nodes).await?;
        insert_commit(&mut tx, id, created_at_ms, parents, root).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(id)
    }

    async fn latest_commit(&self) -> Result<Option<Commit>, StorageError> {
        let row = sqlx::query(
            "SELECT id, created_at_ms, root_hash FROM commits ORDER BY seq DESC LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let id = commit_id_from_blob(row.try_get("id").map_err(db_err)?)?;
        let parents = self.commit_parents(id).await?;
        Ok(Some(decode_commit(&row, &parents)?))
    }

    async fn visit_commits<F>(&self, mut visit: F) -> Result<(), StorageError>
    where
        F: FnMut(&Commit) -> bool + Send,
    {
        let rows = sqlx::query("SELECT id, created_at_ms, root_hash FROM commits ORDER BY seq")
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
        let parents = self.parent_map().await?;
        let mut ids: Vec<CommitId> = Vec::with_capacity(rows.len());
        for row in &rows {
            ids.push(commit_id_from_blob(row.try_get("id").map_err(db_err)?)?);
        }
        // The map holds every edge, so a commit without an entry is a
        // root; an edge naming a commit that is gone is corruption.
        let known: BTreeSet<CommitId> = ids.iter().copied().collect();
        debug_assert!(
            parents.keys().all(|id| known.contains(id)),
            "parent map names a commit that does not exist"
        );
        for (row, id) in rows.iter().zip(ids) {
            let commit = decode_commit(row, parents.get(&id).map_or(&[], Vec::as_slice))?;
            if !visit(&commit) {
                break;
            }
        }
        Ok(())
    }

    async fn apply_commit_incremental(
        &mut self,
        created_at_ms: u64,
        parents: &[CommitId],
        entries: &[CommitEntry],
    ) -> Result<ApplyOutcome, StorageError> {
        sekai_storage::tree::apply_entries(self, created_at_ms, parents, entries).await
    }

    async fn commit_tree(
        &mut self,
        created_at_ms: u64,
        parents: &[CommitId],
        root: RootHash,
        nodes: &TreeNodes,
    ) -> Result<ApplyOutcome, StorageError> {
        let commit = commit_hash(parents, created_at_ms, root);
        let worktree = self.opened_key()?;
        // Every early return further down drops `tx`, which rolls it back:
        // a rejected call writes nothing.
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        // HEAD decides where the commit lands, and the new commit must
        // continue HEAD's commit: moving HEAD onto an unrelated history
        // would fork it. Read both before inserting.
        let head = read_head(&mut *tx, worktree.as_deref()).await?;
        let (base, branch) = match head {
            Head::Branch(branch) => {
                let full = Ref::branch(branch).full_name();
                let row: Option<Vec<u8>> =
                    sqlx::query_scalar("SELECT commit_id FROM refs WHERE name = ?")
                        .bind(&full)
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(db_err)?;
                let exists = row.is_some();
                let base = row.map(commit_id_from_blob).transpose()?;
                (base, Some((full, exists)))
            }
            Head::Detached(commit) => (Some(commit), None),
        };
        if let Some(base) = base
            && !parents.contains(&base)
        {
            return Err(StorageError::NotContinuing { base });
        }
        insert_tree_nodes(&mut tx, nodes).await?;
        insert_commit(&mut tx, commit, created_at_ms, parents, root).await?;
        let id_param = commit_param(commit);
        // HEAD moves onto the new commit in the same transaction: a HEAD
        // lagging behind its history would fork the next commit.
        let landed = match branch {
            Some((full, true)) => sqlx::query("UPDATE refs SET commit_id = ? WHERE name = ?")
                .bind(&id_param[..])
                .bind(full),
            // The first commit on an unborn branch creates it.
            Some((full, false)) => sqlx::query("INSERT INTO refs (name, commit_id) VALUES (?, ?)")
                .bind(full)
                .bind(&id_param[..]),
            None => sqlx::query("UPDATE worktrees SET head_commit = ? WHERE path IS ?")
                .bind(&id_param[..])
                .bind(worktree),
        };
        landed.execute(&mut *tx).await.map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        Ok(ApplyOutcome { id: commit })
    }

    async fn create_ref(&mut self, name: &Ref, commit: CommitId) -> Result<(), StorageError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        check_commit_exists(&mut tx, commit).await?;
        let inserted = sqlx::query(
            "INSERT INTO refs (name, commit_id) VALUES (?, ?) ON CONFLICT(name) DO NOTHING",
        )
        .bind(name.full_name())
        .bind(commit_param(commit))
        .execute(&mut *tx)
        .await
        .map_err(db_err)?
        .rows_affected();
        if inserted == 0 {
            return Err(StorageError::RefExists { name: name.clone() });
        }
        // After the insert, so a taken name reports as taken first; a
        // refusal drops `tx`, which rolls the insert back.
        ensure_not_checked_out(&mut *tx, name).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    async fn move_ref(&mut self, name: &Ref, commit: CommitId) -> Result<(), StorageError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        check_commit_exists(&mut tx, commit).await?;
        ensure_not_checked_out(&mut *tx, name).await?;
        let moved = sqlx::query("UPDATE refs SET commit_id = ? WHERE name = ?")
            .bind(commit_param(commit))
            .bind(name.full_name())
            .execute(&mut *tx)
            .await
            .map_err(db_err)?
            .rows_affected();
        if moved == 0 {
            return Err(StorageError::UnknownRef { name: name.clone() });
        }
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    async fn set_ref(&mut self, name: &Ref, commit: CommitId) -> Result<(), StorageError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        check_commit_exists(&mut tx, commit).await?;
        ensure_not_checked_out(&mut *tx, name).await?;
        sqlx::query(
            "INSERT INTO refs (name, commit_id) VALUES (?, ?)
             ON CONFLICT(name) DO UPDATE SET commit_id = excluded.commit_id",
        )
        .bind(name.full_name())
        .bind(commit_param(commit))
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    async fn rename_ref(
        &mut self,
        old: &Ref,
        new: &Ref,
        force: bool,
    ) -> Result<Option<CommitId>, StorageError> {
        // One transaction, so no worktree can check `new` out, or `old`
        // out of reach, between the checks and the writes.
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let commit = sqlx::query("SELECT name, commit_id FROM refs WHERE name = ?")
            .bind(old.full_name())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?
            .map(|row| decode_ref(&row).map(|record| record.commit))
            .transpose()?;
        if commit.is_none() && !is_checked_out(&mut *tx, old).await? {
            return Err(StorageError::UnknownRef { name: old.clone() });
        }
        if old == new {
            return Ok(commit);
        }
        let taken: Option<i64> = sqlx::query_scalar("SELECT 1 FROM refs WHERE name = ?")
            .bind(new.full_name())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
        // An unborn `old` has no ref to put in `new`'s place, so even
        // `force` keeps an existing `new`.
        if taken.is_some() && (!force || commit.is_none()) {
            return Err(StorageError::RefExists { name: new.clone() });
        }
        ensure_not_checked_out(&mut *tx, new).await?;
        sqlx::query("DELETE FROM refs WHERE name = ?")
            .bind(new.full_name())
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        for statement in [
            "UPDATE refs SET name = ?2 WHERE name = ?1",
            "UPDATE worktrees SET head_ref = ?2 WHERE head_ref = ?1",
        ] {
            sqlx::query(statement)
                .bind(old.full_name())
                .bind(new.full_name())
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
        }
        tx.commit().await.map_err(db_err)?;
        Ok(commit)
    }

    async fn checked_out(&self, name: &Ref) -> Result<bool, StorageError> {
        is_checked_out(&self.pool, name).await
    }

    async fn delete_ref(&mut self, name: &Ref) -> Result<bool, StorageError> {
        // One transaction, so no worktree can check the branch out between
        // the refusal and the DELETE.
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        ensure_not_checked_out(&mut *tx, name).await?;
        let deleted = sqlx::query("DELETE FROM refs WHERE name = ?")
            .bind(name.full_name())
            .execute(&mut *tx)
            .await
            .map_err(db_err)?
            .rows_affected();
        tx.commit().await.map_err(db_err)?;
        Ok(deleted > 0)
    }

    async fn head(&self) -> Result<Head, StorageError> {
        read_head(&self.pool, self.opened_key()?.as_deref()).await
    }

    async fn switch_head(
        &mut self,
        from: &Head,
        branch: &RefName,
        commit: CommitId,
    ) -> Result<(), StorageError> {
        let worktree = self.opened_key()?;
        let target = Ref::branch(branch.clone());
        let full = target.full_name();
        // IMMEDIATE takes the write lock before the first read, so a
        // racing switch waits and then sees this one's HEAD, instead of
        // failing to upgrade a stale snapshot.
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(db_err)?;
        if read_head(&mut *tx, worktree.as_deref()).await? != *from {
            return Err(StorageError::HeadMoved);
        }
        if from.branch() == Some(branch) {
            return Ok(());
        }
        let stored: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT commit_id FROM refs WHERE name = ?")
                .bind(&full)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?;
        let Some(stored) = stored else {
            return Err(StorageError::UnknownRef { name: target });
        };
        if commit_id_from_blob(stored)? != commit {
            return Err(StorageError::BranchMoved { name: target });
        }
        // HEAD is `from`, which names another branch, so only another
        // worktree can hold this one.
        ensure_not_checked_out(&mut *tx, &target).await?;
        sqlx::query("UPDATE worktrees SET head_ref = ?, head_commit = NULL WHERE path IS ?")
            .bind(&full)
            .bind(worktree.as_deref())
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    async fn set_scope(&mut self, scope: &NamedScope) -> Result<(), StorageError> {
        let created_at_ms = millis_param(scope.created_at_ms)?;
        let name = scope.name.as_str();
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        // A replacement keeps the scope row, and with it the id and the
        // creation time; only the whole area set is swapped.
        sqlx::query(
            "INSERT INTO scopes (name, created_at_ms) VALUES (?, ?)
             ON CONFLICT(name) DO NOTHING",
        )
        .bind(name)
        .bind(created_at_ms)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        let scope_id: i64 = sqlx::query_scalar("SELECT id FROM scopes WHERE name = ?")
            .bind(name)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
        sqlx::query("DELETE FROM scope_areas WHERE scope = ?")
            .bind(scope_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        for (dim, rect) in scope.areas() {
            sqlx::query(
                "INSERT INTO scope_areas (scope, dim, x0, z0, x1, z1) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(scope_id)
            .bind(i64::from(dim.raw()))
            .bind(i64::from(rect.x0))
            .bind(i64::from(rect.z0))
            .bind(i64::from(rect.x1))
            .bind(i64::from(rect.z1))
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    async fn lookup_scope(&self, name: &ScopeName) -> Result<Option<NamedScope>, StorageError> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "{SCOPE_QUERY} WHERE scopes.name = ?"
        )))
        .bind(name.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        group_scope_rows(&rows)?
            .into_iter()
            .next()
            .map(|(name, columns)| decode_scope(name, columns))
            .transpose()
    }

    async fn visit_scopes<F>(&self, mut visit: F) -> Result<(), StorageError>
    where
        F: FnMut(&NamedScope) -> bool + Send,
    {
        let rows = sqlx::query(SCOPE_QUERY)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
        for (name, columns) in group_scope_rows(&rows)? {
            if !visit(&decode_scope(name, columns)?) {
                break;
            }
        }
        Ok(())
    }

    async fn delete_scope(&mut self, name: &ScopeName) -> Result<bool, StorageError> {
        // The foreign key cascades the delete onto the scope's areas.
        let deleted = sqlx::query("DELETE FROM scopes WHERE name = ?")
            .bind(name.as_str())
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(deleted.rows_affected() > 0)
    }

    async fn create_remote(&mut self, remote: &Remote) -> Result<(), StorageError> {
        let inserted = sqlx::query(
            "INSERT INTO remotes (name, repo, base_uri) VALUES (?, ?, ?)
             ON CONFLICT(name) DO NOTHING",
        )
        .bind(remote.name.as_str())
        .bind(remote.repo.to_string())
        .bind(&remote.base_uri)
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        if inserted == 0 {
            return Err(StorageError::RemoteExists {
                name: remote.name.clone(),
            });
        }
        Ok(())
    }

    async fn lookup_remote(&self, name: &RemoteName) -> Result<Option<Remote>, StorageError> {
        let row = sqlx::query("SELECT name, repo, base_uri FROM remotes WHERE name = ?")
            .bind(name.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?;
        row.map(|row| decode_remote(&row)).transpose()
    }

    async fn visit_remotes<F>(&self, mut visit: F) -> Result<(), StorageError>
    where
        F: FnMut(&Remote) -> bool + Send,
    {
        let rows =
            sqlx::query("SELECT name, repo, base_uri FROM remotes ORDER BY name COLLATE BINARY")
                .fetch_all(&self.pool)
                .await
                .map_err(db_err)?;
        for row in &rows {
            if !visit(&decode_remote(row)?) {
                break;
            }
        }
        Ok(())
    }

    async fn put_mca_hash(
        &mut self,
        region: RegionHash,
        mca_hash: McaHash,
    ) -> Result<bool, StorageError> {
        let inserted = sqlx::query(
            "INSERT INTO region_cache (region_hash, mca_hash) VALUES (?, ?)
             ON CONFLICT(region_hash) DO NOTHING",
        )
        .bind(&region.as_bytes()[..])
        .bind(&mca_hash.as_bytes()[..])
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        Ok(inserted > 0)
    }

    async fn put_mca_hashes(
        &mut self,
        entries: &[(RegionHash, McaHash)],
    ) -> Result<usize, StorageError> {
        if entries.is_empty() {
            return Ok(0);
        }
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let mut inserted = 0u64;
        for batch in entries.chunks(CACHE_INSERT_BATCH) {
            let mut insert =
                sqlx::QueryBuilder::new("INSERT INTO region_cache (region_hash, mca_hash) ");
            insert.push_values(batch, |mut row, (region, mca_hash)| {
                row.push_bind(&region.as_bytes()[..])
                    .push_bind(&mca_hash.as_bytes()[..]);
            });
            insert.push(" ON CONFLICT(region_hash) DO NOTHING");
            inserted += insert
                .build()
                .execute(&mut *tx)
                .await
                .map_err(db_err)?
                .rows_affected();
        }
        tx.commit().await.map_err(db_err)?;
        Ok(usize::try_from(inserted).unwrap_or(usize::MAX))
    }

    async fn mca_hash(&self, region: RegionHash) -> Result<Option<McaHash>, StorageError> {
        let row: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT mca_hash FROM region_cache WHERE region_hash = ?")
                .bind(&region.as_bytes()[..])
                .fetch_optional(&self.pool)
                .await
                .map_err(db_err)?;
        row.map(|bytes| hash32(bytes).map(McaHash::new)).transpose()
    }

    async fn clear_mca_hashes(&mut self) -> Result<u64, StorageError> {
        let removed = sqlx::query("DELETE FROM region_cache")
            .execute(&self.pool)
            .await
            .map_err(db_err)?
            .rows_affected();
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sekai_util::{DEFAULT_REF_NAME, RefName};
    use sqlx::ConnectOptions as _;
    use sqlx::Connection as _;

    fn branch(raw: &str) -> Ref {
        Ref::branch(RefName::parse(raw).unwrap())
    }

    fn remote(raw: &str) -> Ref {
        Ref::remote(RefName::parse(raw).unwrap())
    }

    fn tag(raw: &str) -> Ref {
        Ref::tag(RefName::parse(raw).unwrap())
    }
    /// A temp dir whose name starts with the calling test's name
    /// (tempfile appends a random suffix), removed when its guard is
    /// dropped at the end of the test, panics included.
    fn tempdir(name: &str) -> (std::path::PathBuf, tempfile::TempDir) {
        let guard = tempfile::Builder::new()
            .prefix(&format!("sekai-{name}-"))
            .tempdir()
            .unwrap();
        (guard.path().to_path_buf(), guard)
    }

    /// A store link no test registers as a worktree.
    const STRAY: &str = "/stray.sekai";

    /// An in-memory store opened through a link no worktree is
    /// registered at, with no main worktree row either.
    async fn bare_meta() -> SqliteMeta {
        SqliteMeta::open(":memory:", Some(PathBuf::from(STRAY)))
            .await
            .unwrap()
    }

    /// An in-memory store opened from its own worktree, as init leaves it:
    /// HEAD unborn on `main`.
    async fn memory_meta() -> SqliteMeta {
        let meta = SqliteMeta::open(":memory:", None).await.unwrap();
        meta.init_worktree().await.unwrap();
        meta
    }

    async fn target(meta: &SqliteMeta, name: &Ref) -> Option<CommitId> {
        meta.lookup_ref(name)
            .await
            .unwrap()
            .map(|record| record.commit)
    }

    #[tokio::test]
    async fn concurrent_openers_create_the_schema_once() {
        let (dir, _guard) = tempdir("concurrent-open");
        let path = dir.join("meta.sqlite");
        let (a, b) = tokio::join!(SqliteMeta::open(&path, None), SqliteMeta::open(&path, None));
        let a = a.unwrap();
        let _b = b.unwrap();
        let tables: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'refs'",
        )
        .fetch_one(&a.pool)
        .await
        .unwrap();
        assert_eq!(tables, 1);
    }

    #[tokio::test]
    async fn a_fresh_store_has_no_refs_and_head_unborn_on_main() {
        let meta = memory_meta().await;
        let mut refs = Vec::new();
        meta.visit_refs(|record| {
            refs.push(record.clone());
            true
        })
        .await
        .unwrap();
        assert_eq!(refs, []);
        assert_eq!(meta.head().await.unwrap(), on_branch(DEFAULT_REF_NAME));
    }

    #[tokio::test]
    async fn an_unborn_head_starts_a_new_root() {
        let mut meta = memory_meta().await;
        // A commit no ref names: the store holds history, but the unborn
        // HEAD has no parent to demand.
        let first = meta.create_commit(1_000, &[]).await.unwrap();

        let second = meta
            .apply_commit_incremental(3_000, &[], &[])
            .await
            .unwrap()
            .id;
        assert_ne!(first, second);
        let main = branch(DEFAULT_REF_NAME);
        assert_eq!(target(&meta, &main).await, Some(second));
        assert_eq!(meta.commit_parents(second).await.unwrap(), Vec::new());
    }

    #[tokio::test]
    async fn the_first_commit_on_a_branch_without_a_row_creates_it() {
        let mut meta = memory_meta().await;
        sqlx::query("UPDATE worktrees SET head_ref = 'refs/heads/fresh'")
            .execute(&meta.pool)
            .await
            .unwrap();
        let first = meta
            .apply_commit_incremental(1_000, &[], &[])
            .await
            .unwrap()
            .id;
        let created = meta.lookup_ref(&branch("fresh")).await.unwrap().unwrap();
        assert_eq!(created, CommitRef::new(branch("fresh"), first));
        // `main` stays without a row: the commit landed on HEAD alone.
        let main = branch(DEFAULT_REF_NAME);
        assert_eq!(target(&meta, &main).await, None);
    }

    #[tokio::test]
    async fn a_commit_moves_only_the_opened_worktrees_head() {
        let mut meta = memory_meta().await;
        let first = meta
            .apply_commit_incremental(1_000, &[], &[])
            .await
            .unwrap()
            .id;
        meta.create_ref(&branch("other"), first).await.unwrap();
        meta.add_worktree(&key("/worlds/other"), on_branch("other"))
            .await
            .unwrap();
        meta.add_worktree(&key("/worlds/detached"), Head::Detached(first))
            .await
            .unwrap();

        let second = meta
            .apply_commit_incremental(2_000, &[first], &[])
            .await
            .unwrap()
            .id;
        let main = branch(DEFAULT_REF_NAME);
        assert_eq!(target(&meta, &main).await, Some(second));
        assert_eq!(target(&meta, &branch("other")).await, Some(first));
        assert!(
            meta.worktrees()
                .await
                .unwrap()
                .contains(&worktree("/worlds/detached", Head::Detached(first)))
        );
    }

    #[tokio::test]
    async fn open_keys_a_link_as_worktree_rows_are_keyed() {
        // A relative spelling finds the row its absolute key carries.
        let link = Path::new("worlds/a/.sekai");
        let meta = SqliteMeta::open(":memory:", Some(link.to_path_buf()))
            .await
            .unwrap();
        meta.add_worktree(&key(link), on_branch("feature"))
            .await
            .unwrap();
        assert_eq!(meta.head().await.unwrap(), on_branch("feature"));
    }

    #[tokio::test]
    async fn an_unregistered_link_has_no_head() {
        let link = Path::new("/stray.sekai");
        let meta = SqliteMeta::open(":memory:", Some(link.to_path_buf()))
            .await
            .unwrap();
        assert!(
            matches!(meta.head().await, Err(StorageError::UnknownWorktree { location }) if location == key(link))
        );
    }

    #[tokio::test]
    async fn the_root_opens_the_main_worktree_whatever_links_exist() {
        let meta = memory_meta().await;
        meta.add_worktree(&key("/worlds/a/.sekai"), on_branch("feature"))
            .await
            .unwrap();
        assert_eq!(meta.head().await.unwrap(), on_branch(DEFAULT_REF_NAME));
    }

    #[tokio::test]
    async fn a_missing_main_worktree_row_is_corruption() {
        let meta = SqliteMeta::open(":memory:", None).await.unwrap();
        let err = meta.head().await.unwrap_err();
        assert!(
            matches!(
                &err,
                StorageError::Backend {
                    backend: "worktree",
                    ..
                }
            ),
            "unexpected error: {err}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_location_that_cannot_be_a_key_still_serves_reads() {
        use std::os::unix::ffi::OsStrExt as _;
        let link = Path::new(std::ffi::OsStr::from_bytes(b"/st\xffore.sekai"));
        let mut meta = SqliteMeta::open(":memory:", Some(link.to_path_buf()))
            .await
            .unwrap();
        let first = meta.create_commit(1_000, &[]).await.unwrap();
        assert!(meta.lookup_commit(first).await.unwrap().is_some());
        assert!(matches!(
            meta.head().await.unwrap_err(),
            StorageError::Backend { .. }
        ));
        assert!(matches!(
            meta.apply_commit_incremental(2_000, &[first], &[])
                .await
                .unwrap_err(),
            StorageError::Backend { .. }
        ));
    }

    #[tokio::test]
    async fn a_detached_head_moves_itself_and_no_branch() {
        let mut meta = memory_meta().await;
        let first = meta
            .apply_commit_incremental(1_000, &[], &[])
            .await
            .unwrap()
            .id;
        sqlx::query("UPDATE worktrees SET head_ref = NULL, head_commit = ?")
            .bind(commit_param(first))
            .execute(&meta.pool)
            .await
            .unwrap();
        assert_eq!(meta.head().await.unwrap(), Head::Detached(first));

        let err = meta
            .apply_commit_incremental(2_000, &[], &[])
            .await
            .unwrap_err();
        assert!(matches!(err, StorageError::NotContinuing { base } if base == first));
        let second = meta
            .apply_commit_incremental(3_000, &[first], &[])
            .await
            .unwrap()
            .id;
        assert_eq!(meta.head().await.unwrap(), Head::Detached(second));
        let main = branch(DEFAULT_REF_NAME);
        assert_eq!(target(&meta, &main).await, Some(first));
    }

    #[tokio::test]
    async fn a_ref_cannot_name_a_missing_commit() {
        let mut meta = memory_meta().await;
        let feature = branch("feature");

        // A stale target is a typed error, not an opaque foreign-key
        // violation, and the ref does not appear.
        let missing = CommitId([0xEE; 32]);
        let err = meta.create_ref(&feature, missing).await.unwrap_err();
        assert!(matches!(err, StorageError::UnknownCommit { id } if id == missing));
        assert!(meta.lookup_ref(&feature).await.unwrap().is_none());

        let root = meta.create_commit(1_000, &[]).await.unwrap();
        meta.create_ref(&feature, root).await.unwrap();
        let err = meta.move_ref(&feature, missing).await.unwrap_err();
        assert!(matches!(err, StorageError::UnknownCommit { id } if id == missing));
        assert_eq!(
            meta.lookup_ref(&feature).await.unwrap().unwrap().commit,
            root
        );
    }

    #[tokio::test]
    async fn refs_visit_in_full_refname_order() {
        let mut meta = memory_meta().await;
        let root = meta.create_commit(0, &[]).await.unwrap();
        for name in ["z", "a/b", "a-b", "A"] {
            meta.create_ref(&branch(name), root).await.unwrap();
        }
        for name in ["origin/main", "a/b"] {
            meta.create_ref(&remote(name), root).await.unwrap();
        }
        let mut seen = Vec::new();
        meta.visit_refs(|record| {
            seen.push(record.name.full_name());
            true
        })
        .await
        .unwrap();
        let mut sorted = seen.clone();
        sorted.sort();
        assert_eq!(seen, sorted);
        assert_eq!(seen.len(), 6);
        // Stored names are full refnames.
        let stored: Vec<String> = sqlx::query_scalar("SELECT name FROM refs ORDER BY name")
            .fetch_all(&meta.pool)
            .await
            .unwrap();
        assert_eq!(stored, seen);
    }

    /// The key a linked worktree row carries for the link at `path`,
    /// absolute on every platform (`/x` resolves to `C:\x` on Windows).
    fn key(path: impl AsRef<Path>) -> String {
        store_key(path).unwrap()
    }

    /// A linked worktree row as the store keeps it.
    fn worktree(path: impl AsRef<Path>, head: Head) -> WorktreeRow {
        WorktreeRow {
            link: Some(key(path)),
            head,
        }
    }

    /// The main worktree row as the store keeps it.
    const fn main_worktree(head: Head) -> WorktreeRow {
        WorktreeRow { link: None, head }
    }

    fn on_branch(raw: &str) -> Head {
        Head::Branch(RefName::parse(raw).unwrap())
    }

    #[tokio::test]
    async fn worktrees_round_trip_in_path_order() {
        let mut meta = bare_meta().await;
        let first = meta.create_commit(1_000, &[]).await.unwrap();
        let added = [
            worktree("/worlds/main", on_branch(DEFAULT_REF_NAME)),
            worktree("/worlds/b", on_branch("feature")),
            worktree("/worlds/a", Head::Detached(first)),
        ];
        for one in &added {
            meta.add_worktree(one.link.as_deref().unwrap(), one.head.clone())
                .await
                .unwrap();
        }
        assert_eq!(
            meta.worktrees().await.unwrap(),
            [added[2].clone(), added[1].clone(), added[0].clone()]
        );
    }

    #[tokio::test]
    async fn remove_worktree_deletes_only_the_named_row() {
        let meta = bare_meta().await;
        meta.add_worktree(&key("/worlds/a"), on_branch("feature"))
            .await
            .unwrap();
        meta.add_worktree(&key("/worlds/b"), on_branch("other"))
            .await
            .unwrap();

        meta.remove_worktree(&key("/worlds/a")).await.unwrap();
        assert_eq!(
            meta.worktrees().await.unwrap(),
            [worktree("/worlds/b", on_branch("other"))]
        );
        // An absent key is a no-op, so a rollback stays safe to retry.
        meta.remove_worktree(&key("/worlds/a")).await.unwrap();
    }

    #[tokio::test]
    async fn init_worktree_is_idempotent_and_keeps_head() {
        let meta = memory_meta().await;
        assert_eq!(
            meta.worktrees().await.unwrap(),
            [main_worktree(on_branch(DEFAULT_REF_NAME))]
        );

        // A re-init keeps the row even once its HEAD has moved on.
        sqlx::query("UPDATE worktrees SET head_ref = 'refs/heads/feature' WHERE path IS NULL")
            .execute(&meta.pool)
            .await
            .unwrap();
        meta.init_worktree().await.unwrap();
        assert_eq!(
            meta.worktrees().await.unwrap(),
            [main_worktree(on_branch("feature"))]
        );
    }

    #[tokio::test]
    async fn the_main_worktree_lists_first_and_stays_single() {
        let meta = memory_meta().await;
        meta.add_worktree(&key("/a"), on_branch("feature"))
            .await
            .unwrap();
        assert_eq!(
            meta.worktrees().await.unwrap(),
            [
                main_worktree(on_branch(DEFAULT_REF_NAME)),
                worktree("/a", on_branch("feature")),
            ]
        );
        let err = sqlx::query("INSERT INTO worktrees (path, head_ref) VALUES (NULL, ?)")
            .bind("refs/heads/other")
            .execute(&meta.pool)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("UNIQUE"), "{err}");
    }

    #[tokio::test]
    async fn worktrees_keep_one_path_and_one_head_per_branch() {
        let mut meta = bare_meta().await;
        let main = worktree("/worlds/main", on_branch(DEFAULT_REF_NAME));
        meta.add_worktree(main.link.as_deref().unwrap(), main.head.clone())
            .await
            .unwrap();

        for refused in [
            worktree("/worlds/main", on_branch("other")),
            worktree("/worlds/other", on_branch(DEFAULT_REF_NAME)),
        ] {
            assert!(
                meta.add_worktree(refused.link.as_deref().unwrap(), refused.head.clone())
                    .await
                    .is_err(),
                "{refused:?} is refused"
            );
        }
        // Detached HEADs may share a commit.
        let first = meta.create_commit(1_000, &[]).await.unwrap();
        for path in ["/worlds/a", "/worlds/b"] {
            meta.add_worktree(&key(path), Head::Detached(first))
                .await
                .unwrap();
        }
        assert_eq!(meta.worktrees().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn a_corrupt_worktree_head_row_fails_loudly() {
        let (dir, _guard) = tempdir("corrupt-head");
        let path = dir.join("meta.sqlite");
        let mut meta = SqliteMeta::open(&path, None).await.unwrap();
        let first = meta.create_commit(1_000, &[]).await.unwrap();
        meta.add_worktree(&key("/worlds/main"), Head::Detached(first))
            .await
            .unwrap();

        // The table's CHECK normally rejects a row with both HEAD columns
        // set; disable it on a dedicated connection so no pooled
        // connection inherits the pragma.
        let mut raw = SqliteConnectOptions::new()
            .filename(&path)
            .connect()
            .await
            .unwrap();
        sqlx::query("PRAGMA ignore_check_constraints = ON")
            .execute(&mut raw)
            .await
            .unwrap();
        sqlx::query("UPDATE worktrees SET head_ref = 'refs/heads/main'")
            .execute(&mut raw)
            .await
            .unwrap();
        raw.close().await.unwrap();

        let err = meta.worktrees().await.unwrap_err();
        assert!(
            matches!(
                &err,
                StorageError::Backend {
                    backend: "worktree",
                    ..
                }
            ),
            "unexpected error: {err}"
        );
        assert!(err.to_string().contains(&key("/worlds/main")), "{err}");
    }

    #[tokio::test]
    async fn the_schema_refuses_short_ref_names_and_unborn_rows() {
        let mut meta = memory_meta().await;
        let root = meta.create_commit(0, &[]).await.unwrap();
        let insert = |name: &'static str, commit: Option<Vec<u8>>| {
            sqlx::query("INSERT INTO refs (name, commit_id) VALUES (?, ?)")
                .bind(name)
                .bind(commit)
                .execute(&meta.pool)
        };
        assert!(insert("main2", Some(commit_param(root))).await.is_err());
        assert!(
            insert("refs/notes/v1", Some(commit_param(root)))
                .await
                .is_err()
        );
        assert!(insert("refs/heads/main", None).await.is_err());
        assert!(
            insert("refs/heads/main", Some(commit_param(root)))
                .await
                .is_ok()
        );
        assert!(
            insert("refs/remotes/origin/main", Some(commit_param(root)))
                .await
                .is_ok()
        );
        assert!(
            insert("refs/tags/v1", Some(commit_param(root)))
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn the_schema_refuses_non_32_byte_hashes() {
        let mut meta = memory_meta().await;
        let first = meta.create_commit(1_000, &[]).await.unwrap();
        let second = meta.create_commit(2_000, &[first]).await.unwrap();
        let root = meta.lookup_commit(first).await.unwrap().unwrap().root;
        let short = vec![0u8; 31];
        let fresh = [0xA5u8; 32];

        for query in [
            "INSERT INTO root_tree (hash, node) VALUES (?, ?)",
            "INSERT INTO dim_tree (hash, node) VALUES (?, ?)",
            "INSERT INTO region_tree (hash, node) VALUES (?, ?)",
        ] {
            let err = sqlx::query(query)
                .bind(&short)
                .bind(Vec::<u8>::new())
                .execute(&meta.pool)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("CHECK"), "{query}: {err}");
        }

        for (id, root_hash) in [
            (short.as_slice(), &root.as_bytes()[..]),
            (&fresh[..], short.as_slice()),
        ] {
            let err =
                sqlx::query("INSERT INTO commits (id, created_at_ms, root_hash) VALUES (?, 0, ?)")
                    .bind(id)
                    .bind(root_hash)
                    .execute(&meta.pool)
                    .await
                    .unwrap_err();
            assert!(err.to_string().contains("CHECK"), "{err}");
        }

        for (child, parent) in [
            (short.clone(), commit_param(first)),
            (commit_param(second), short.clone()),
        ] {
            let err = sqlx::query("INSERT INTO commit_parents (child_id, parent_id) VALUES (?, ?)")
                .bind(child)
                .bind(parent)
                .execute(&meta.pool)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("CHECK"), "{err}");
        }

        let err = sqlx::query("INSERT INTO refs (name, commit_id) VALUES (?, ?)")
            .bind("refs/heads/short")
            .bind(&short)
            .execute(&meta.pool)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("CHECK"), "{err}");

        let err =
            sqlx::query("INSERT INTO worktrees (path, head_ref, head_commit) VALUES (?, NULL, ?)")
                .bind("/worlds/short")
                .bind(&short)
                .execute(&meta.pool)
                .await
                .unwrap_err();
        assert!(err.to_string().contains("CHECK"), "{err}");

        for (region, mca) in [
            (short.as_slice(), &fresh[..]),
            (&fresh[..], short.as_slice()),
        ] {
            let err = sqlx::query("INSERT INTO region_cache (region_hash, mca_hash) VALUES (?, ?)")
                .bind(region)
                .bind(mca)
                .execute(&meta.pool)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("CHECK"), "{err}");
        }
    }

    #[tokio::test]
    async fn no_worktree_head_names_a_tag() {
        let meta = memory_meta().await;
        let err = sqlx::query("UPDATE worktrees SET head_ref = 'refs/tags/main'")
            .execute(&meta.pool)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("CHECK"), "{err}");
        assert_eq!(meta.head().await.unwrap(), on_branch(DEFAULT_REF_NAME));
    }

    /// A tag of the unborn branch HEAD names is its own ref: HEAD does not
    /// hold it, a commit lands on the branch alone, and the errors name the
    /// full refname, since the short name is ambiguous.
    #[tokio::test]
    async fn a_tag_and_a_branch_share_a_short_name() {
        let mut meta = memory_meta().await;
        let main_branch = branch(DEFAULT_REF_NAME);
        let main_tag = tag(DEFAULT_REF_NAME);
        let tagged = meta.create_commit(1_000, &[]).await.unwrap();

        meta.create_ref(&main_tag, tagged).await.unwrap();
        assert!(!meta.checked_out(&main_tag).await.unwrap());
        assert_eq!(target(&meta, &main_branch).await, None);

        let born = meta
            .apply_commit_incremental(2_000, &[], &[])
            .await
            .unwrap()
            .id;
        assert_eq!(target(&meta, &main_branch).await, Some(born));
        assert_eq!(target(&meta, &main_tag).await, Some(tagged));
        let mut seen = Vec::new();
        meta.visit_refs(|record| {
            seen.push(record.clone());
            true
        })
        .await
        .unwrap();
        assert_eq!(
            seen,
            [
                CommitRef::new(main_branch.clone(), born),
                CommitRef::new(main_tag.clone(), tagged),
            ]
        );

        let err = meta.create_ref(&main_tag, born).await.unwrap_err();
        assert_eq!(err.to_string(), "ref already exists: refs/tags/main");
        let err = meta.move_ref(&tag("gone"), born).await.unwrap_err();
        assert_eq!(err.to_string(), "unknown ref: refs/tags/gone");
        let err = meta.delete_ref(&main_branch).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "branch is checked out by a worktree: refs/heads/main"
        );

        // No HEAD holds a tag, so it moves and goes freely.
        meta.move_ref(&main_tag, born).await.unwrap();
        assert!(meta.delete_ref(&main_tag).await.unwrap());
        assert_eq!(target(&meta, &main_branch).await, Some(born));
    }

    /// The branch each worktree's HEAD names, the main worktree's first.
    async fn head_refs(meta: &SqliteMeta) -> Vec<Option<String>> {
        sqlx::query_scalar("SELECT head_ref FROM worktrees ORDER BY path IS NOT NULL, path")
            .fetch_all(&meta.pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn rename_ref_carries_heads_and_guards_the_new_name() {
        let mut meta = memory_meta().await;
        let root = meta.create_commit(1_000, &[]).await.unwrap();
        for name in ["dev", "taken"] {
            meta.create_ref(&branch(name), root).await.unwrap();
        }
        meta.add_worktree(&key("/worlds/dev"), on_branch("dev"))
            .await
            .unwrap();
        meta.add_worktree(&key("/worlds/held"), on_branch("held"))
            .await
            .unwrap();

        let err = meta
            .rename_ref(&branch("gone"), &branch("x"), true)
            .await
            .unwrap_err();
        assert!(matches!(err, StorageError::UnknownRef { ref name } if *name == branch("gone")));
        assert_eq!(
            meta.rename_ref(&branch("dev"), &branch("dev"), false)
                .await
                .unwrap(),
            Some(root)
        );
        let err = meta
            .rename_ref(&branch("dev"), &branch("taken"), false)
            .await
            .unwrap_err();
        assert!(matches!(err, StorageError::RefExists { ref name } if *name == branch("taken")));
        // A HEAD's branch, born or unborn, is never the new name.
        for held in ["main", "held"] {
            let err = meta
                .rename_ref(&branch("taken"), &branch(held), true)
                .await
                .unwrap_err();
            assert!(
                matches!(err, StorageError::BranchCheckedOut { ref name } if *name == branch(held)),
                "{err}"
            );
        }
        assert_eq!(target(&meta, &branch("taken")).await, Some(root));

        // `force` overwrites; the worktree on `dev` follows the rename.
        assert_eq!(
            meta.rename_ref(&branch("dev"), &branch("taken"), true)
                .await
                .unwrap(),
            Some(root)
        );
        assert_eq!(target(&meta, &branch("dev")).await, None);
        assert_eq!(target(&meta, &branch("taken")).await, Some(root));
        let full = |raw: &str| Some(format!("refs/heads/{raw}"));
        assert_eq!(
            head_refs(&meta).await,
            [full("main"), full("taken"), full("held")]
        );

        // An unborn branch has no ref to replace `taken` with, so even
        // `force` leaves it.
        let err = meta
            .rename_ref(&branch("main"), &branch("taken"), true)
            .await
            .unwrap_err();
        assert!(matches!(err, StorageError::RefExists { ref name } if *name == branch("taken")));
        assert_eq!(target(&meta, &branch("taken")).await, Some(root));
        assert_eq!(
            head_refs(&meta).await,
            [full("main"), full("taken"), full("held")]
        );

        // The main worktree's unborn branch renames its HEAD only.
        assert_eq!(
            meta.rename_ref(&branch("main"), &branch("trunk"), false)
                .await
                .unwrap(),
            None
        );
        assert_eq!(target(&meta, &branch("trunk")).await, None);
        assert_eq!(
            head_refs(&meta).await,
            [full("trunk"), full("taken"), full("held")]
        );
    }

    #[tokio::test]
    async fn create_ref_refuses_a_taken_or_checked_out_name() {
        let mut meta = memory_meta().await;
        let main = branch(DEFAULT_REF_NAME);
        let feature = branch("feature");
        let held = branch("held");
        let first = meta.create_commit(1_000, &[]).await.unwrap();
        let second = meta.create_commit(2_000, &[first]).await.unwrap();
        meta.add_worktree(&key("/worlds/held"), on_branch("held"))
            .await
            .unwrap();

        // An unborn branch has no row, but the HEAD naming it holds the
        // name: this worktree's and another's alike.
        for name in [&main, &held] {
            let err = meta.create_ref(name, first).await.unwrap_err();
            assert!(
                matches!(err, StorageError::BranchCheckedOut { .. }),
                "{err}"
            );
            assert_eq!(target(&meta, name).await, None);
        }

        meta.create_ref(&feature, first).await.unwrap();
        let err = meta.create_ref(&feature, second).await.unwrap_err();
        assert!(matches!(err, StorageError::RefExists { ref name } if *name == branch("feature")));
        assert_eq!(target(&meta, &feature).await, Some(first));

        // A taken name reports as taken, checked out or not.
        let born = meta
            .apply_commit_incremental(3_000, &[], &[])
            .await
            .unwrap()
            .id;
        let err = meta.create_ref(&main, first).await.unwrap_err();
        assert!(matches!(err, StorageError::RefExists { ref name } if *name == branch("main")));
        assert_eq!(target(&meta, &main).await, Some(born));
    }

    #[tokio::test]
    async fn checked_out_reports_every_worktrees_head() {
        let meta = memory_meta().await;
        let main = branch(DEFAULT_REF_NAME);
        let held = branch("held");
        let free = branch("free");
        meta.add_worktree(&key("/worlds/held"), on_branch("held"))
            .await
            .unwrap();

        assert!(meta.checked_out(&main).await.unwrap());
        assert!(meta.checked_out(&held).await.unwrap());
        assert!(!meta.checked_out(&free).await.unwrap());
    }

    #[tokio::test]
    async fn a_ref_moves_backwards_too() {
        let mut meta = memory_meta().await;
        let feature = branch("feature");
        let first = meta.create_commit(1_000, &[]).await.unwrap();
        let second = meta.create_commit(2_000, &[first]).await.unwrap();
        meta.create_ref(&feature, second).await.unwrap();

        // A ref may move anywhere, backwards included.
        meta.move_ref(&feature, first).await.unwrap();
        assert_eq!(target(&meta, &feature).await, Some(first));
    }

    #[tokio::test]
    async fn moving_a_missing_ref_is_refused() {
        let mut meta = memory_meta().await;
        let root = meta.create_commit(1_000, &[]).await.unwrap();
        let err = meta.move_ref(&branch("missing"), root).await.unwrap_err();
        assert!(matches!(err, StorageError::UnknownRef { ref name } if *name == branch("missing")));
        assert!(meta.lookup_ref(&branch("missing")).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_branch_a_head_names_cannot_be_moved() {
        let mut meta = memory_meta().await;
        let main = branch(DEFAULT_REF_NAME);
        let loose = meta.create_commit(500, &[]).await.unwrap();

        // Unborn: moving it would bypass the first commit.
        let err = meta.move_ref(&main, loose).await.unwrap_err();
        assert!(
            matches!(err, StorageError::BranchCheckedOut { ref name } if *name == branch("main"))
        );
        assert_eq!(target(&meta, &main).await, None);

        // Born: only a commit moves it.
        let first = meta
            .apply_commit_incremental(1_000, &[], &[])
            .await
            .unwrap()
            .id;
        let err = meta.move_ref(&main, loose).await.unwrap_err();
        assert!(matches!(err, StorageError::BranchCheckedOut { .. }));
        assert_eq!(target(&meta, &main).await, Some(first));

        // Another worktree's HEAD is held the same way.
        meta.create_ref(&branch("other"), first).await.unwrap();
        meta.add_worktree(&key("/worlds/other"), on_branch("other"))
            .await
            .unwrap();
        let err = meta.move_ref(&branch("other"), loose).await.unwrap_err();
        assert!(
            matches!(err, StorageError::BranchCheckedOut { ref name } if *name == branch("other"))
        );
    }

    #[tokio::test]
    async fn a_switch_attaches_an_unborn_or_detached_head() {
        let mut meta = memory_meta().await;
        let loose = meta.create_commit(500, &[]).await.unwrap();
        meta.create_ref(&branch("dev"), loose).await.unwrap();
        let dev = RefName::parse("dev").unwrap();

        // HEAD's own unborn branch: nothing to check, nothing changes.
        let main = RefName::parse(DEFAULT_REF_NAME).unwrap();
        meta.switch_head(&on_branch("main"), &main, loose)
            .await
            .unwrap();
        assert_eq!(meta.head().await.unwrap(), on_branch("main"));

        // HEAD unborn on `main`: no ref of `main` is left behind.
        meta.switch_head(&on_branch("main"), &dev, loose)
            .await
            .unwrap();
        assert_eq!(meta.head().await.unwrap(), on_branch("dev"));
        assert_eq!(target(&meta, &branch(DEFAULT_REF_NAME)).await, None);

        sqlx::query("UPDATE worktrees SET head_ref = NULL, head_commit = ?")
            .bind(commit_param(loose))
            .execute(&meta.pool)
            .await
            .unwrap();
        meta.switch_head(&Head::Detached(loose), &dev, loose)
            .await
            .unwrap();
        assert_eq!(meta.head().await.unwrap(), on_branch("dev"));
    }

    #[tokio::test]
    async fn a_store_opened_from_no_worktree_switches_nothing() {
        let mut meta = bare_meta().await;
        let loose = meta.create_commit(500, &[]).await.unwrap();
        let err = meta
            .switch_head(&on_branch("main"), &RefName::parse("dev").unwrap(), loose)
            .await
            .unwrap_err();
        assert!(matches!(err, StorageError::UnknownWorktree { .. }), "{err}");
    }

    /// Two worktrees switching to one branch at once: one of them gets
    /// it, the other sees it taken.
    #[tokio::test]
    async fn racing_switches_to_one_branch_let_one_through() {
        let (dir, _guard) = tempdir("switch-race");
        let db = dir.join("meta.sqlite");
        let link = dir.join("linked.sekai");
        let mut own = SqliteMeta::open(&db, None).await.unwrap();
        own.init_worktree().await.unwrap();
        let root = own.create_commit(500, &[]).await.unwrap();
        own.create_ref(&branch("dev"), root).await.unwrap();
        own.add_worktree(&key(&link), on_branch("side"))
            .await
            .unwrap();
        let mut linked = SqliteMeta::open(&db, Some(link)).await.unwrap();
        let dev = RefName::parse("dev").unwrap();
        let (on_main, on_side) = (on_branch("main"), on_branch("side"));

        let (from_own, from_linked) = tokio::join!(
            own.switch_head(&on_main, &dev, root),
            linked.switch_head(&on_side, &dev, root),
        );
        let refused = match (&from_own, &from_linked) {
            (Ok(()), Err(err)) | (Err(err), Ok(())) => err,
            other => panic!("exactly one switch must pass: {other:?}"),
        };
        assert!(
            matches!(refused, StorageError::BranchCheckedOut { name } if *name == branch("dev")),
            "{refused}"
        );
        let heads = [own.head().await.unwrap(), linked.head().await.unwrap()];
        assert_eq!(
            heads
                .iter()
                .filter(|head| **head == on_branch("dev"))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn recording_the_same_commit_twice_is_idempotent() {
        let mut meta = memory_meta().await;
        let first = meta.create_commit(1_000, &[]).await.unwrap();
        let again = meta.create_commit(1_000, &[]).await.unwrap();
        assert_eq!(first, again);
        let mut commits = Vec::new();
        meta.visit_commits(|commit| {
            commits.push(commit.id);
            true
        })
        .await
        .unwrap();
        assert_eq!(commits, [first]);
    }

    #[tokio::test]
    async fn a_commit_must_continue_heads_commit() {
        let mut meta = memory_meta().await;
        let root = meta
            .apply_commit_incremental(1_000, &[], &[])
            .await
            .unwrap()
            .id;

        let err = meta
            .apply_commit_incremental(2_000, &[], &[])
            .await
            .unwrap_err();
        assert!(matches!(err, StorageError::NotContinuing { base } if base == root));

        // The rejected call wrote nothing.
        assert_eq!(meta.latest_commit().await.unwrap().unwrap().id, root);
        let main = branch(DEFAULT_REF_NAME);
        assert_eq!(target(&meta, &main).await, Some(root));

        let next = meta
            .apply_commit_incremental(3_000, &[root], &[])
            .await
            .unwrap()
            .id;
        assert_ne!(next, root);
    }

    #[tokio::test]
    async fn a_corrupt_ref_row_fails_loudly() {
        let mut meta = memory_meta().await;
        let root = meta.create_commit(0, &[]).await.unwrap();
        // Names are re-validated on decode: a row the schema no longer
        // accepts is corruption, never a new ref name.
        sqlx::query("INSERT INTO refs (name, commit_id) VALUES ('refs/heads/bad name', ?)")
            .bind(commit_param(root))
            .execute(&meta.pool)
            .await
            .unwrap();

        let err = meta.visit_refs(|_| true).await.unwrap_err();
        assert!(
            matches!(err, StorageError::InvalidRefName { name } if name == "refs/heads/bad name")
        );
    }

    #[tokio::test]
    async fn a_commit_from_an_unknown_worktree_writes_nothing() {
        // Opened from a location no worktree is registered at: the store
        // holds a history but has no HEAD.
        let mut meta = bare_meta().await;
        let first = meta.create_commit(1_000, &[]).await.unwrap();

        let err = meta
            .apply_commit_incremental(2_000, &[first], &[])
            .await
            .unwrap_err();
        assert!(
            matches!(&err, StorageError::UnknownWorktree { location } if *location == key(STRAY))
        );
        assert!(matches!(
            meta.head().await,
            Err(StorageError::UnknownWorktree { .. })
        ));

        let mut commits = Vec::new();
        meta.visit_commits(|commit| {
            commits.push(commit.clone());
            true
        })
        .await
        .unwrap();
        assert_eq!(commits.len(), 1, "the failed commit left a row behind");
        assert_eq!(commits[0].id, first);
    }

    #[tokio::test]
    async fn a_branch_a_head_names_survives_a_delete_attempt() {
        let mut meta = memory_meta().await;
        let main = branch(DEFAULT_REF_NAME);
        let other = branch("feature");
        let held = branch("held");
        let root = meta.create_commit(500, &[]).await.unwrap();
        meta.create_ref(&other, root).await.unwrap();
        meta.create_ref(&held, root).await.unwrap();
        meta.add_worktree(&key("/worlds/held"), on_branch("held"))
            .await
            .unwrap();

        // HEAD's unborn branch is refused before the lookup, as Git does.
        for (name, exists) in [(&main, false), (&held, true)] {
            assert!(matches!(
                meta.delete_ref(name).await,
                Err(StorageError::BranchCheckedOut { .. })
            ));
            assert_eq!(meta.lookup_ref(name).await.unwrap().is_some(), exists);
        }
        assert!(meta.delete_ref(&other).await.unwrap());
        assert!(!meta.delete_ref(&other).await.unwrap());
    }

    #[tokio::test]
    async fn a_commit_cannot_name_a_missing_commit_as_parent() {
        let mut meta = memory_meta().await;
        let missing = CommitId([9; 32]);
        assert!(matches!(
            meta.create_commit(1_000, &[missing]).await,
            Err(StorageError::UnknownCommit { id }) if id == missing
        ));
        // The rejected attempt left nothing behind.
        assert!(meta.latest_commit().await.unwrap().is_none());
        let edges: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM commit_parents")
            .fetch_one(&meta.pool)
            .await
            .unwrap();
        assert_eq!(edges, 0);

        // A rejection on a store that already holds a history leaves that
        // history alone.
        let root = meta.create_commit(2_000, &[]).await.unwrap();
        assert!(matches!(
            meta.create_commit(3_000, &[missing]).await,
            Err(StorageError::UnknownCommit { id }) if id == missing
        ));
        assert_eq!(meta.latest_commit().await.unwrap().unwrap().id, root);
        let edges: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM commit_parents")
            .fetch_one(&meta.pool)
            .await
            .unwrap();
        assert_eq!(edges, 0);
    }

    #[tokio::test]
    async fn commit_rows_store_canonical_tree_bytes() {
        use sekai_util::{ChunkHash, Dimension, RegionKind};
        let mut meta = memory_meta().await;
        let coord = ChunkCoord::new(Dimension::OVERWORLD, RegionKind::Region, 5, 5);
        let id = meta
            .apply_commit_incremental(
                1_000,
                &[],
                &[sekai_util::CommitEntry::new(
                    coord,
                    Some(ChunkHash::new([1; 32])),
                )],
            )
            .await
            .unwrap()
            .id;
        let record = meta.lookup_commit(id).await.unwrap().unwrap();

        let root_bytes: Vec<u8> = sqlx::query_scalar("SELECT node FROM root_tree WHERE hash = ?")
            .bind(&record.root.as_bytes()[..])
            .fetch_one(&meta.pool)
            .await
            .unwrap();
        let root = RootNode::decode(&root_bytes, record.root).unwrap();
        let dim_hash = root.get(Dimension::OVERWORLD.raw()).unwrap();
        let dim_bytes: Vec<u8> = sqlx::query_scalar("SELECT node FROM dim_tree WHERE hash = ?")
            .bind(&dim_hash.as_bytes()[..])
            .fetch_one(&meta.pool)
            .await
            .unwrap();
        let dim = DimNode::decode(&dim_bytes, dim_hash).unwrap();
        let region_hash = dim.get(RegionKind::Region, 0, 0).unwrap();
        let region_bytes: Vec<u8> =
            sqlx::query_scalar("SELECT node FROM region_tree WHERE hash = ?")
                .bind(&region_hash.as_bytes()[..])
                .fetch_one(&meta.pool)
                .await
                .unwrap();
        let region = RegionNode::decode(&region_bytes, region_hash).unwrap();
        assert_eq!(region.get(5, 5), Some(ChunkHash::new([1; 32])));
    }

    #[tokio::test]
    async fn stored_tree_corruption_fails_loudly() {
        use sekai_storage::Repository as _;
        let meta = memory_meta().await;
        let hash = RootHash::new([9; 32]);
        sqlx::query("INSERT INTO root_tree (hash, node) VALUES (?, ?)")
            .bind(&hash.as_bytes()[..])
            .bind(Vec::<u8>::new())
            .execute(&meta.pool)
            .await
            .unwrap();
        let err = meta.read_root_node(hash).await.unwrap_err();
        assert!(
            matches!(
                err,
                StorageError::Tree(sekai_storage::TreeError::HashMismatch { .. })
            ),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn a_commit_spanning_node_insert_batches_records_every_region() {
        use sekai_storage::Repository as _;
        use sekai_util::{ChunkHash, RegionKind};
        let mut meta = memory_meta().await;
        // One chunk per region, so the region table alone spans three batches.
        // Region nodes are content-addressed: a repeating blob would collapse
        // same-slot regions into one node, so every blob must be distinct.
        let rows = NODE_INSERT_BATCH * 2 + 3;
        let entries: Vec<CommitEntry> = (0..rows)
            .map(|i| {
                let x = i32::try_from(i).unwrap() * 32;
                let coord = ChunkCoord::new(Dimension::OVERWORLD, RegionKind::Region, x, -x);
                let mut hash = [0u8; 32];
                hash[..2].copy_from_slice(&u16::try_from(i).unwrap().to_le_bytes());
                CommitEntry::new(coord, Some(ChunkHash::new(hash)))
            })
            .collect();
        let commit = meta.apply_commit(1_000, &[], &entries).await.unwrap();

        let mut recorded = Vec::new();
        meta.visit_commit_chunks(commit, |entry| {
            recorded.push(*entry);
            true
        })
        .await
        .unwrap();
        recorded.sort();
        let mut expected = entries;
        expected.sort();
        assert_eq!(recorded, expected);
    }

    #[tokio::test]
    async fn cache_batch_spanning_insert_batches_records_every_entry() {
        let mut meta = memory_meta().await;
        let rows = CACHE_INSERT_BATCH * 2 + 3;
        let entries: Vec<(RegionHash, McaHash)> = (0..rows)
            .map(|i| {
                let mut region = [0u8; 32];
                region[..8].copy_from_slice(&u64::try_from(i).unwrap().to_be_bytes());
                let mca_hash = McaHash::new([u8::try_from(i % 256).unwrap(); 32]);
                (RegionHash::new(region), mca_hash)
            })
            .collect();
        assert_eq!(meta.put_mca_hashes(&entries).await.unwrap(), rows);
        for &(region, mca_hash) in &entries {
            assert_eq!(meta.mca_hash(region).await.unwrap(), Some(mca_hash));
        }
    }

    fn scope(name: &str) -> NamedScope {
        NamedScope::new(
            ScopeName::parse(name).unwrap(),
            vec![(Dimension::OVERWORLD, Rect::new(0, 0, 1, 1))],
            1_000,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn deleting_a_scope_drops_its_areas() {
        let mut meta = memory_meta().await;
        let record = scope("spawn");
        meta.set_scope(&record).await.unwrap();
        assert!(meta.delete_scope(&record.name).await.unwrap());
        let areas: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scope_areas")
            .fetch_one(&meta.pool)
            .await
            .unwrap();
        assert_eq!(areas, 0);
    }

    #[tokio::test]
    async fn a_corrupt_scope_fails_loudly() {
        let meta = memory_meta().await;

        // Names re-validate on decode.
        sqlx::query("INSERT INTO scopes (name, created_at_ms) VALUES ('bad name', 0)")
            .execute(&meta.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO scope_areas (scope, dim, x0, z0, x1, z1) \
             SELECT id, 0, 0, 0, 0, 0 FROM scopes WHERE name = 'bad name'",
        )
        .execute(&meta.pool)
        .await
        .unwrap();
        let err = meta.visit_scopes(|_| true).await.unwrap_err();
        assert!(matches!(err, StorageError::InvalidScopeName { name } if name == "bad name"));
        sqlx::query("DELETE FROM scopes")
            .execute(&meta.pool)
            .await
            .unwrap();

        // A scope without areas would select nothing: `NamedScope::new`
        // refuses one, so a stored one is corruption.
        sqlx::query("INSERT INTO scopes (name, created_at_ms) VALUES ('empty', 0)")
            .execute(&meta.pool)
            .await
            .unwrap();
        let empty = ScopeName::parse("empty").unwrap();
        let err = meta.lookup_scope(&empty).await.unwrap_err();
        assert!(matches!(err, StorageError::EmptyScope { name } if name == "empty"));
    }

    fn remote_record(name: &str, repo: &str, base_uri: &str) -> Remote {
        Remote::new(
            RemoteName::parse(name).unwrap(),
            RepoAddress::parse(repo).unwrap(),
            base_uri.to_owned(),
        )
    }

    #[tokio::test]
    async fn remotes_round_trip_in_name_order_and_refuse_a_taken_name() {
        let mut meta = memory_meta().await;
        let origin = remote_record("origin", "foo/bar", "https://example.com");
        assert!(meta.lookup_remote(&origin.name).await.unwrap().is_none());
        meta.create_remote(&origin).await.unwrap();
        assert_eq!(
            meta.lookup_remote(&origin.name).await.unwrap(),
            Some(origin.clone())
        );

        let err = meta.create_remote(&origin).await.unwrap_err();
        assert!(matches!(err, StorageError::RemoteExists { name } if name == origin.name));

        // Names are byte-wise and case-sensitive; the visitor stops when
        // asked and otherwise sees the whole table in name order.
        for record in [
            remote_record("Origin", "other/repo", "https://other.example"),
            remote_record("hub/main", "foo/bar", "https://hub.example"),
        ] {
            meta.create_remote(&record).await.unwrap();
        }
        let mut names = Vec::new();
        meta.visit_remotes(|record| {
            names.push(record.name.clone());
            true
        })
        .await
        .unwrap();
        assert_eq!(
            names,
            ["Origin", "hub/main", "origin"].map(|name| RemoteName::parse(name).unwrap())
        );
        let mut visited = 0;
        meta.visit_remotes(|_| {
            visited += 1;
            false
        })
        .await
        .unwrap();
        assert_eq!(visited, 1, "the visitor stops early");
    }

    #[tokio::test]
    async fn a_corrupt_remote_fails_loudly() {
        let meta = memory_meta().await;

        // Names re-validate on decode.
        sqlx::query(
            "INSERT INTO remotes (name, repo, base_uri) VALUES ('bad name', 'foo/bar', 'https://x')",
        )
        .execute(&meta.pool)
        .await
        .unwrap();
        let err = meta.visit_remotes(|_| true).await.unwrap_err();
        assert!(matches!(err, StorageError::InvalidRemoteName { name } if name == "bad name"));
        sqlx::query("DELETE FROM remotes")
            .execute(&meta.pool)
            .await
            .unwrap();

        // Repository addresses re-validate too.
        sqlx::query(
            "INSERT INTO remotes (name, repo, base_uri) VALUES ('origin', 'foo', 'https://x')",
        )
        .execute(&meta.pool)
        .await
        .unwrap();
        let name = RemoteName::parse("origin").unwrap();
        let err = meta.lookup_remote(&name).await.unwrap_err();
        assert!(matches!(err, StorageError::InvalidRepoAddress { address } if address == "foo"));
        sqlx::query("DELETE FROM remotes")
            .execute(&meta.pool)
            .await
            .unwrap();

        // The table rejects empty values even through direct writes.
        for (name, repo, base_uri) in [
            ("", "foo/bar", "https://x"),
            ("origin", "", "https://x"),
            ("origin", "foo/bar", ""),
        ] {
            assert!(
                sqlx::query("INSERT INTO remotes (name, repo, base_uri) VALUES (?, ?, ?)")
                    .bind(name)
                    .bind(repo)
                    .bind(base_uri)
                    .execute(&meta.pool)
                    .await
                    .is_err(),
                "{name:?}/{repo:?}/{base_uri:?} is refused"
            );
        }
    }
}
