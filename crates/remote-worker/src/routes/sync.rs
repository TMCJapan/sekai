//! Remote sync protocol: `GET {base}/info/refs`, `POST {base}/fetch`, and
//! `POST {base}/push` (ADR-0041).
//!
//! Objects live in D1 scoped to the fork network's shared history
//! (`migrations/0012_objects.sql`). Fetch validates the want/have request,
//! gates wanted commits on reachability from the repository's own refs
//! (ADR-0050), subtracts the `have` closure and the trees anchored by the
//! `have` seeds, and returns the remaining commits, snapshot-tree nodes, and
//! chunk blobs in the typed object stream the remote client verifies. Push
//! verifies the uploaded object stream and applies compare-and-swap ref
//! commands atomically.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::{Stream, StreamExt};
use postcard::{DecodeError, DeserializerError, UnexpectedEnd};
use sekai_anvil::verify_chunk_hash;
use sekai_remote_client::protocol::{
    CommitRecord, HASH_ALGORITHM, MAX_LIST_HASHES, MAX_OBJECT_LEN, MAX_RESPONSE_LEN, ObjectRecord,
    PROTOCOL_VERSION,
};
use sekai_storage::{DimNode, RegionNode, RootNode, STORE_VERSION, commit_hash};
use sekai_util::{
    ChunkHash, Commit, CommitId, DimHash, Ref, RefKind, RefName, RegionHash, RootHash,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::{
    D1Database, D1PreparedStatement, D1Type, Request, Response, Result, RouteContext, console_log,
    wasm_bindgen::JsValue,
};

use super::DB_BINDING;
use super::auth;
use super::dimension_sizes::{dim_region_hashes, region_blob_hashes};
use crate::error::ApiError;
use crate::origin::{self, AllowedOrigin};

/// The repository's default active branch, advertised as its short name.
const ACTIVE_SHORT_REF: &str = "main";
/// The stored full refname of the default active branch.
const ACTIVE_FULL_REF: &str = "refs/heads/main";

/// Largest accepted fetch request body.
const MAX_FETCH_BODY_BYTES: usize = 256 * 1024;
/// Largest number of commits one closure walk may visit, bounding D1 work and
/// worker memory per request. Chunked hash reads are issued as D1 batches so
/// reaching this cap does not take thousands of sequential round trips.
const MAX_CLOSURE_COMMITS: usize = 100_000;
/// Bound on bound parameters per D1 statement (D1 limits bound parameters).
const QUERY_BATCH: usize = 64;
/// Bound on statements per D1 batch call: chunked hash reads collapse into a
/// handful of round trips while keeping each request modest.
const STATEMENT_BATCH: usize = 32;
/// Largest hash set one D1 batch call can cover in a single round trip.
const MAX_QUERY_HASHES: usize = QUERY_BATCH * STATEMENT_BATCH;
/// Bound on seed roots per recursive closure CTE query (one parameter is the
/// history id).
const CLOSURE_BATCH: usize = QUERY_BATCH - 1;
/// Bound on total blob payload bytes loaded in one batch, keeping payload
/// memory bounded while letting many small chunks share a query.
const BLOB_BATCH_BYTES: usize = 8 * 1024 * 1024;
/// Bound on tree-node bytes loaded in one batch. Dimensions can approach
/// `MAX_OBJECT_LEN`, so this keeps one query batch well below the Worker
/// memory budget.
const TREE_BATCH_BYTES: usize = 4 * 1024 * 1024;
/// Bound on total tree-node bytes expanded while indexing the `have` seeds.
/// `have` is only a subtraction hint: ignoring additional trees past this
/// cap can only re-send objects, never omit needed ones.
const HAVE_TREE_BYTES: usize = 4 * 1024 * 1024;
/// Bound on SQL statements in the single atomic D1 batch one push applies.
/// A push is all-or-nothing, so it cannot be split across batch calls; this
/// keeps the write inside the D1 per-invocation query budget instead of
/// failing as an opaque storage error.
const MAX_PUSH_STATEMENTS: usize = 1000;
/// Largest commit timestamp D1 can store as an exact JavaScript number.
const MAX_SAFE_TIMESTAMP_MS: u64 = (1 << 53) - 1;

const SELECT_REPOSITORY: &str = "\
SELECT r.id, r.history_id
FROM repositories r
JOIN organizations o ON o.id = r.organization
WHERE o.name = ?1 AND r.name = ?2";

const SELECT_REFS: &str = "\
SELECT name, commit_hash, created_at_ms
FROM refs
WHERE repository_id = ?1
ORDER BY name COLLATE BINARY";

type Hash = [u8; 32];

/// A repository resolved by its wire address.
#[derive(Debug, Clone)]
struct Repository {
    id: Uuid,
    history_id: Uuid,
}

/// One row of the repository's refs table.
#[derive(Debug, Clone)]
struct RefEntry {
    name: String,
    commit: Hash,
    created_at_ms: i64,
}

/// One stored commit's metadata needed to rebuild its wire payload.
#[derive(Debug, Clone)]
struct CommitRow {
    created_at_ms: u64,
    root: Hash,
}

/// Snapshot-tree table selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreeTable {
    Root,
    Dim,
    Region,
}

impl TreeTable {
    const fn name(self) -> &'static str {
        match self {
            Self::Root => "root_tree",
            Self::Dim => "dim_tree",
            Self::Region => "region_tree",
        }
    }
}

/// Storage operations the fetch endpoints need, kept behind a small boundary
/// so the closure logic can be tested against native SQLite and an in-memory
/// fake as well as the Workers D1 bridge.
trait FetchStore {
    async fn repository(
        &self,
        organization: &str,
        name: &str,
    ) -> std::result::Result<Option<Repository>, Failure>;

    async fn refs(&self, repository: &Repository) -> std::result::Result<Vec<RefEntry>, Failure>;

    async fn commits(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, CommitRow>, Failure>;

    async fn parents(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, Vec<Hash>>, Failure>;

    async fn closure(
        &self,
        history_id: &Uuid,
        roots: &BTreeSet<Hash>,
        limit_failure: fn() -> Failure,
    ) -> std::result::Result<BTreeSet<Hash>, Failure>;

    async fn tree_node_sizes(
        &self,
        history_id: &Uuid,
        table: TreeTable,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, usize>, Failure>;

    async fn tree_nodes(
        &self,
        history_id: &Uuid,
        table: TreeTable,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, Vec<u8>>, Failure>;

    async fn blob_sizes(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, usize>, Failure>;

    async fn blobs(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, Vec<u8>>, Failure>;
}

/// An error rendered as the API-wide `{code, message}` body at its status.
#[derive(Debug)]
struct Failure {
    status: u16,
    error: ApiError,
}

impl Failure {
    fn respond(self) -> Result<Response> {
        self.error.respond(self.status)
    }
}

fn repository_not_found(organization: &str, name: &str) -> Failure {
    Failure {
        status: 404,
        error: ApiError {
            code: "repository_not_found",
            message: format!("repository {organization}/{name} does not exist"),
        },
    }
}

fn commit_not_found(commit: Hash, organization: &str, name: &str) -> Failure {
    Failure {
        status: 404,
        error: ApiError {
            code: "commit_not_found",
            message: format!(
                "commit {} is not reachable from repository {organization}/{name}",
                hex_hash(commit)
            ),
        },
    }
}

fn invalid_hash(field: &str, raw: &str) -> Failure {
    Failure {
        status: 422,
        error: ApiError {
            code: "invalid_hash",
            message: format!(
                "{field} hash {raw:?} is invalid: expected 64 lowercase hex characters"
            ),
        },
    }
}

fn invalid_list(field: &str, kind: &str, len: usize) -> Failure {
    Failure {
        status: 422,
        error: ApiError {
            code: "invalid_request",
            message: format!("{field} lists {len} {kind}, exceeding {MAX_LIST_HASHES}"),
        },
    }
}

const fn bad_request(message: String) -> Failure {
    Failure {
        status: 400,
        error: ApiError {
            code: "bad_request",
            message,
        },
    }
}

const fn request_too_large(message: String) -> Failure {
    Failure {
        status: 413,
        error: ApiError {
            code: "request_too_large",
            message,
        },
    }
}

const fn response_too_large(message: String) -> Failure {
    Failure {
        status: 413,
        error: ApiError {
            code: "response_too_large",
            message,
        },
    }
}

fn closure_too_large() -> Failure {
    response_too_large(format!("commit closure exceeds cap {MAX_CLOSURE_COMMITS}"))
}

fn push_closure_too_large() -> Failure {
    validation_failure(
        "closure_too_large",
        format!("commit ancestry exceeds cap {MAX_CLOSURE_COMMITS}"),
    )
}

#[cfg(target_arch = "wasm32")]
fn log_error(message: &str) {
    worker::console_error!("{message}");
}

#[cfg(not(target_arch = "wasm32"))]
const fn log_error(_message: &str) {}

fn storage_failure(detail: impl std::fmt::Display) -> Failure {
    log_error(&format!("sync storage failed: {detail}"));
    Failure {
        status: 500,
        error: ApiError {
            code: "storage_error",
            message: "repository storage failed".to_owned(),
        },
    }
}

fn hex_hash(hash: Hash) -> String {
    CommitId(hash).to_string()
}

fn hash_from_vec(bytes: Vec<u8>) -> std::result::Result<Hash, Failure> {
    bytes
        .try_into()
        .map_err(|_| storage_failure("stored hash column is not 32 bytes"))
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

async fn query_rows<T: DeserializeOwned>(
    db: &D1Database,
    sql: &str,
    binds: &[D1Type<'_>],
) -> std::result::Result<Vec<T>, Failure> {
    db.prepare(sql)
        .bind_refs(binds)
        .map_err(storage_failure)?
        .all()
        .await
        .map_err(storage_failure)?
        .results::<T>()
        .map_err(storage_failure)
}

/// One SQL statement with its bound parameters, ready for a D1 batch call.
type BoundStatement<'a> = (String, Vec<D1Type<'a>>);

async fn query_rows_batched<T: DeserializeOwned>(
    db: &D1Database,
    statements: &[BoundStatement<'_>],
) -> std::result::Result<Vec<T>, Failure> {
    let mut rows = Vec::new();
    for group in statements.chunks(STATEMENT_BATCH) {
        let prepared = group
            .iter()
            .map(|(sql, binds)| {
                db.prepare(sql.as_str())
                    .bind_refs(binds.as_slice())
                    .map_err(storage_failure)
            })
            .collect::<std::result::Result<Vec<_>, Failure>>()?;
        let results = db.batch(prepared).await.map_err(storage_failure)?;
        for result in results {
            rows.extend(result.results::<T>().map_err(storage_failure)?);
        }
    }
    Ok(rows)
}

/// Build one history-scoped `IN (...)` statement per query batch.
fn hash_statements<'a>(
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
///
/// `CROSS JOIN` pins `closure` as the outer loop so SQLite seeks parents
/// through the primary key instead of scanning every edge in the history on
/// each recursion step.
fn closure_sql(seed_count: usize) -> String {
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

/// D1-backed [`FetchStore`].
struct D1FetchStore<'a> {
    db: &'a D1Database,
}

#[derive(Deserialize)]
struct RepositoryRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    id: Uuid,
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    history_id: Uuid,
}

#[derive(Deserialize)]
struct RefRow {
    name: String,
    commit_hash: Vec<u8>,
    created_at_ms: i64,
}

#[derive(Deserialize)]
struct CommitDbRow {
    commit_hash: Vec<u8>,
    created_at_ms: i64,
    root_hash: Vec<u8>,
}

#[derive(Deserialize)]
struct ParentDbRow {
    commit_hash: Vec<u8>,
    parent_hash: Vec<u8>,
}

#[derive(Deserialize)]
struct ClosureDbRow {
    commit_hash: Vec<u8>,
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

impl FetchStore for D1FetchStore<'_> {
    async fn repository(
        &self,
        organization: &str,
        name: &str,
    ) -> std::result::Result<Option<Repository>, Failure> {
        let row: Option<RepositoryRow> = self
            .db
            .prepare(SELECT_REPOSITORY)
            .bind_refs(&[D1Type::Text(organization), D1Type::Text(name)])
            .map_err(storage_failure)?
            .first(None)
            .await
            .map_err(storage_failure)?;
        Ok(row.map(|row| Repository {
            id: row.id,
            history_id: row.history_id,
        }))
    }

    async fn refs(&self, repository: &Repository) -> std::result::Result<Vec<RefEntry>, Failure> {
        let rows: Vec<RefRow> = query_rows(
            self.db,
            SELECT_REFS,
            &[D1Type::Blob(repository.id.as_bytes())],
        )
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(RefEntry {
                    name: row.name,
                    commit: hash_from_vec(row.commit_hash)?,
                    created_at_ms: row.created_at_ms,
                })
            })
            .collect()
    }

    async fn commits(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, CommitRow>, Failure> {
        let mut out = BTreeMap::new();
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(history_id, &all, |count| {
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
            let created_at_ms = u64::try_from(row.created_at_ms)
                .map_err(|_| storage_failure("stored commit timestamp is negative"))?;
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

    async fn parents(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, Vec<Hash>>, Failure> {
        let mut out: BTreeMap<Hash, Vec<Hash>> = BTreeMap::new();
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(history_id, &all, |count| {
            format!(
                "SELECT commit_hash, parent_hash FROM commit_parents \
                 WHERE history_id = ? AND commit_hash IN ({}) \
                 ORDER BY commit_hash, parent_hash",
                placeholders(count)
            )
        });
        let rows: Vec<ParentDbRow> = query_rows_batched(self.db, &statements).await?;
        for row in rows {
            let child = hash_from_vec(row.commit_hash)?;
            let parent = hash_from_vec(row.parent_hash)?;
            out.entry(child).or_default().push(parent);
        }
        Ok(out)
    }

    async fn closure(
        &self,
        history_id: &Uuid,
        roots: &BTreeSet<Hash>,
        limit_failure: fn() -> Failure,
    ) -> std::result::Result<BTreeSet<Hash>, Failure> {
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
            binds.push(D1Type::Blob(history_id.as_bytes()));
            let rows: Vec<ClosureDbRow> = query_rows(self.db, &sql, &binds).await?;
            if rows.len() > MAX_CLOSURE_COMMITS {
                return Err(limit_failure());
            }
            for row in rows {
                out.insert(hash_from_vec(row.commit_hash)?);
                if out.len() > MAX_CLOSURE_COMMITS {
                    return Err(limit_failure());
                }
            }
        }
        Ok(out)
    }

    async fn tree_node_sizes(
        &self,
        history_id: &Uuid,
        table: TreeTable,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, usize>, Failure> {
        let mut out = BTreeMap::new();
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(history_id, &all, |count| {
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
            let size = usize::try_from(row.size)
                .map_err(|_| storage_failure("stored tree node size is negative"))?;
            out.insert(hash, size);
        }
        Ok(out)
    }

    async fn tree_nodes(
        &self,
        history_id: &Uuid,
        table: TreeTable,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, Vec<u8>>, Failure> {
        let mut out = BTreeMap::new();
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(history_id, &all, |count| {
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

    async fn blob_sizes(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, usize>, Failure> {
        let mut out = BTreeMap::new();
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(history_id, &all, |count| {
            format!(
                "SELECT hash, length(payload) AS size FROM blobs \
                 WHERE history_id = ? AND hash IN ({})",
                placeholders(count)
            )
        });
        let rows: Vec<HashSizeDbRow> = query_rows_batched(self.db, &statements).await?;
        for row in rows {
            let hash = hash_from_vec(row.hash)?;
            let size = usize::try_from(row.size)
                .map_err(|_| storage_failure("stored blob size is negative"))?;
            out.insert(hash, size);
        }
        Ok(out)
    }

    async fn blobs(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, Vec<u8>>, Failure> {
        let mut out = BTreeMap::new();
        let all: Vec<Hash> = hashes.iter().copied().collect();
        let statements = hash_statements(history_id, &all, |count| {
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
}

/// Advertisement returned by `GET {base}/info/refs`.
#[derive(Debug, Serialize)]
struct Advertisement {
    protocol: u32,
    repository: String,
    schema_version: u32,
    hash: &'static str,
    active: &'static str,
    refs: Vec<AdvertisedRef>,
    capabilities: Vec<&'static str>,
}

/// One ref in the advertisement.
#[derive(Debug, Serialize)]
struct AdvertisedRef {
    name: String,
    commit: String,
    active: bool,
    created_at_ms: i64,
}

async fn advertisement<S: FetchStore>(
    store: &S,
    organization: &str,
    name: &str,
) -> std::result::Result<Advertisement, Failure> {
    let repository = store
        .repository(organization, name)
        .await?
        .ok_or_else(|| repository_not_found(organization, name))?;
    let refs = store.refs(&repository).await?;
    Ok(Advertisement {
        protocol: PROTOCOL_VERSION,
        repository: format!("{organization}/{name}"),
        schema_version: STORE_VERSION,
        hash: HASH_ALGORITHM,
        active: ACTIVE_SHORT_REF,
        refs: refs
            .into_iter()
            .map(|entry| AdvertisedRef {
                active: entry.name == ACTIVE_FULL_REF,
                name: entry.name,
                commit: hex_hash(entry.commit),
                created_at_ms: entry.created_at_ms,
            })
            .collect(),
        capabilities: Vec::new(),
    })
}

/// `POST {base}/fetch` request body.
#[derive(Debug, Deserialize)]
struct FetchRequest {
    want: Vec<String>,
    have: Vec<String>,
}

/// Parsed want/have hashes.
struct ParsedFetch {
    want: BTreeSet<Hash>,
    have: BTreeSet<Hash>,
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn parse_hash(raw: &str) -> Option<Hash> {
    let bytes = raw.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut hash = [0u8; 32];
    for (index, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let high = hex_nibble(pair[0])?;
        let low = hex_nibble(pair[1])?;
        hash[index] = (high << 4) | low;
    }
    Some(hash)
}

fn parse_hash_list(field: &str, raw: &[String]) -> std::result::Result<BTreeSet<Hash>, Failure> {
    if raw.len() > MAX_LIST_HASHES {
        return Err(invalid_list(field, "commits", raw.len()));
    }
    let mut hashes = BTreeSet::new();
    for value in raw {
        let hash = parse_hash(value).ok_or_else(|| invalid_hash(field, value))?;
        hashes.insert(hash);
    }
    Ok(hashes)
}

fn parse_fetch(request: &FetchRequest) -> std::result::Result<ParsedFetch, Failure> {
    Ok(ParsedFetch {
        want: parse_hash_list("want", &request.want)?,
        have: parse_hash_list("have", &request.have)?,
    })
}

fn parse_fetch_body(bytes: &[u8]) -> std::result::Result<FetchRequest, Failure> {
    if bytes.len() > MAX_FETCH_BODY_BYTES {
        return Err(request_too_large(format!(
            "fetch request body of {} bytes exceeds cap {MAX_FETCH_BODY_BYTES}",
            bytes.len()
        )));
    }
    serde_json::from_slice(bytes).map_err(|err| bad_request(format!("invalid JSON body: {err}")))
}

/// Stream the request body and stop before buffering more than `limit` bytes.
///
/// Reading through `Request::stream()` keeps a chunked body from being
/// materialized by `Request::bytes()` before the cap is checked.
async fn read_body_bounded<S>(stream: S, limit: usize) -> std::result::Result<Vec<u8>, Failure>
where
    S: Stream<Item = Result<Vec<u8>>>,
{
    let mut stream = std::pin::pin!(stream);
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|err| bad_request(format!("could not read request body: {err}")))?;
        if chunk.len() > limit.saturating_sub(bytes.len()) {
            return Err(request_too_large(format!(
                "request body exceeds cap {limit} bytes"
            )));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

type RegionCoord = (u8, i32, i32);

fn root_children(hash: Hash, node: &[u8]) -> std::result::Result<Vec<Hash>, Failure> {
    let decoded = RootNode::decode(node, RootHash::new(hash)).map_err(|err| {
        storage_failure(format!("root tree {} is invalid: {err}", hex_hash(hash)))
    })?;
    Ok(decoded
        .entries()
        .iter()
        .map(|entry| *entry.hash().as_bytes())
        .collect())
}

fn dim_entries(hash: Hash, node: &[u8]) -> std::result::Result<Vec<(RegionCoord, Hash)>, Failure> {
    let decoded = DimNode::decode(node, DimHash::new(hash))
        .map_err(|err| storage_failure(format!("dim tree {} is invalid: {err}", hex_hash(hash))))?;
    Ok(decoded
        .entries()
        .iter()
        .map(|entry| {
            (
                (entry.kind().raw(), entry.rx(), entry.rz()),
                *entry.hash().as_bytes(),
            )
        })
        .collect())
}

fn region_children(hash: Hash, node: &[u8]) -> std::result::Result<Vec<Hash>, Failure> {
    let decoded = RegionNode::decode(node, RegionHash::new(hash)).map_err(|err| {
        storage_failure(format!("region tree {} is invalid: {err}", hex_hash(hash)))
    })?;
    Ok(decoded
        .entries()
        .iter()
        .map(|entry| *entry.hash.as_bytes())
        .collect())
}

/// Tree objects reachable from the `have` seed commits (the client's ref
/// targets and graph tips). Only root and dimension nodes are indexed here;
/// region nodes are loaded later only at coordinates matching changed wanted
/// regions, so an incremental fetch does not walk the whole have history or
/// snapshot.
#[derive(Debug, Default)]
struct HaveTrees {
    roots: BTreeSet<Hash>,
    dims: BTreeSet<Hash>,
    regions: BTreeSet<Hash>,
    region_coords: BTreeMap<RegionCoord, BTreeSet<Hash>>,
    /// Remaining shared tree-node byte budget from `HAVE_TREE_BYTES` for
    /// candidate have region nodes loaded later.
    remaining_bytes: usize,
}

async fn collect_have_trees<S: FetchStore>(
    store: &S,
    history_id: &Uuid,
    root_hashes: BTreeSet<Hash>,
) -> std::result::Result<HaveTrees, Failure> {
    let mut have = HaveTrees {
        roots: root_hashes,
        remaining_bytes: HAVE_TREE_BYTES,
        ..HaveTrees::default()
    };
    if have.roots.is_empty() {
        return Ok(have);
    }
    let mut remaining = HAVE_TREE_BYTES;
    let mut dims = BTreeSet::new();
    let root_sizes = store
        .tree_node_sizes(history_id, TreeTable::Root, &have.roots)
        .await?;
    for batch in node_batches(&root_sizes)? {
        let bytes = batch_bytes(&batch, &root_sizes);
        if bytes > remaining {
            break;
        }
        remaining -= bytes;
        let root_nodes = store
            .tree_nodes(history_id, TreeTable::Root, &batch)
            .await?;
        for (hash, node) in root_nodes {
            dims.extend(root_children(hash, &node)?);
        }
    }
    have.dims = dims;
    if have.dims.is_empty() || remaining == 0 {
        have.remaining_bytes = remaining;
        return Ok(have);
    }
    let mut regions = BTreeSet::new();
    let mut region_coords: BTreeMap<RegionCoord, BTreeSet<Hash>> = BTreeMap::new();
    let dim_sizes = store
        .tree_node_sizes(history_id, TreeTable::Dim, &have.dims)
        .await?;
    for batch in node_batches(&dim_sizes)? {
        let bytes = batch_bytes(&batch, &dim_sizes);
        if bytes > remaining {
            break;
        }
        remaining -= bytes;
        let dim_nodes = store.tree_nodes(history_id, TreeTable::Dim, &batch).await?;
        for (hash, node) in dim_nodes {
            for (coord, region) in dim_entries(hash, &node)? {
                regions.insert(region);
                region_coords.entry(coord).or_default().insert(region);
            }
        }
    }
    have.regions = regions;
    have.region_coords = region_coords;
    have.remaining_bytes = remaining;
    Ok(have)
}

fn require_loaded<V>(
    requested: &BTreeSet<Hash>,
    loaded: &BTreeMap<Hash, V>,
    what: &str,
) -> std::result::Result<(), Failure> {
    if let Some(missing) = requested.iter().find(|hash| !loaded.contains_key(*hash)) {
        return Err(storage_failure(format!(
            "{what} {} is missing",
            hex_hash(*missing)
        )));
    }
    Ok(())
}

fn batch_bytes(batch: &BTreeSet<Hash>, sizes: &BTreeMap<Hash, usize>) -> usize {
    batch
        .iter()
        .filter_map(|hash| sizes.get(hash).copied())
        .fold(0, usize::saturating_add)
}

fn object_batches(
    sizes: &BTreeMap<Hash, usize>,
    max_bytes: usize,
) -> std::result::Result<Vec<BTreeSet<Hash>>, Failure> {
    let mut batches_out = Vec::new();
    let mut current = BTreeSet::new();
    let mut current_bytes = 0usize;
    for (&hash, &size) in sizes {
        let payload_u64 = u64::try_from(size)
            .map_err(|_| response_too_large(String::from("object payload length overflow")))?;
        if payload_u64 > MAX_OBJECT_LEN {
            return Err(response_too_large(format!(
                "object payload of {payload_u64} bytes exceeds cap {MAX_OBJECT_LEN}"
            )));
        }
        if !current.is_empty()
            && (current.len() >= MAX_QUERY_HASHES || current_bytes.saturating_add(size) > max_bytes)
        {
            batches_out.push(core::mem::take(&mut current));
            current_bytes = 0;
        }
        current.insert(hash);
        current_bytes = current_bytes.saturating_add(size);
    }
    if !current.is_empty() {
        batches_out.push(current);
    }
    Ok(batches_out)
}

fn blob_batches(
    sizes: &BTreeMap<Hash, usize>,
) -> std::result::Result<Vec<BTreeSet<Hash>>, Failure> {
    object_batches(sizes, BLOB_BATCH_BYTES)
}

fn node_batches(
    sizes: &BTreeMap<Hash, usize>,
) -> std::result::Result<Vec<BTreeSet<Hash>>, Failure> {
    object_batches(sizes, TREE_BATCH_BYTES)
}

async fn append_blobs<S: FetchStore>(
    store: &S,
    history_id: &Uuid,
    hashes: &BTreeSet<Hash>,
    out: &mut Vec<u8>,
) -> std::result::Result<(), Failure> {
    let sizes = store.blob_sizes(history_id, hashes).await?;
    require_loaded(hashes, &sizes, "blob")?;
    for batch in blob_batches(&sizes)? {
        let blobs = store.blobs(history_id, &batch).await?;
        require_loaded(&batch, &blobs, "blob")?;
        for (hash, payload) in blobs {
            write_record(
                out,
                &ObjectRecord::Blob {
                    hash: ChunkHash::new(hash),
                    payload,
                },
            )?;
        }
    }
    Ok(())
}

/// Append the wanted tree nodes and blobs to the response stream, skipping
/// objects already present in `have`. Each level is loaded, encoded, and
/// dropped before the next, and blobs are loaded in bounded batches so the
/// response is not resident twice.
async fn append_want_objects<S: FetchStore>(
    store: &S,
    history_id: &Uuid,
    root_hashes: &BTreeSet<Hash>,
    have: &HaveTrees,
    out: &mut Vec<u8>,
) -> std::result::Result<(), Failure> {
    let roots_requested: BTreeSet<Hash> = root_hashes.difference(&have.roots).copied().collect();
    let mut dims_requested = BTreeSet::new();
    if !roots_requested.is_empty() {
        let sizes = store
            .tree_node_sizes(history_id, TreeTable::Root, &roots_requested)
            .await?;
        require_loaded(&roots_requested, &sizes, "root tree node")?;
        for batch in node_batches(&sizes)? {
            let roots = store
                .tree_nodes(history_id, TreeTable::Root, &batch)
                .await?;
            require_loaded(&batch, &roots, "root tree node")?;
            for (hash, node) in roots {
                for child in root_children(hash, &node)? {
                    if !have.dims.contains(&child) {
                        dims_requested.insert(child);
                    }
                }
                write_record(
                    out,
                    &ObjectRecord::Root {
                        hash: RootHash::new(hash),
                        payload: node,
                    },
                )?;
            }
        }
    }

    let mut regions_requested = BTreeSet::new();
    let mut candidate_have_regions = BTreeSet::new();
    if !dims_requested.is_empty() {
        let sizes = store
            .tree_node_sizes(history_id, TreeTable::Dim, &dims_requested)
            .await?;
        require_loaded(&dims_requested, &sizes, "dim tree node")?;
        for batch in node_batches(&sizes)? {
            let dims = store.tree_nodes(history_id, TreeTable::Dim, &batch).await?;
            require_loaded(&batch, &dims, "dim tree node")?;
            for (hash, node) in dims {
                for (coord, child) in dim_entries(hash, &node)? {
                    if !have.regions.contains(&child) {
                        regions_requested.insert(child);
                        if let Some(regions) = have.region_coords.get(&coord) {
                            candidate_have_regions.extend(regions.iter().copied());
                        }
                    }
                }
                write_record(
                    out,
                    &ObjectRecord::Dim {
                        hash: DimHash::new(hash),
                        payload: node,
                    },
                )?;
            }
        }
    }

    // Compare changed wanted regions only with the have region nodes at the
    // same coordinates. Objects shared through another coordinate are re-sent
    // instead, which the client deduplicates locally. The shared tree-node
    // budget also bounds these hint loads; stopping early only re-sends blobs.
    let mut have_blobs = BTreeSet::new();
    let mut remaining = have.remaining_bytes;
    if !candidate_have_regions.is_empty() && remaining > 0 {
        let sizes = store
            .tree_node_sizes(history_id, TreeTable::Region, &candidate_have_regions)
            .await?;
        for batch in node_batches(&sizes)? {
            let bytes = batch_bytes(&batch, &sizes);
            if bytes > remaining {
                break;
            }
            remaining -= bytes;
            let regions = store
                .tree_nodes(history_id, TreeTable::Region, &batch)
                .await?;
            for (hash, node) in regions {
                have_blobs.extend(region_children(hash, &node)?);
            }
        }
    }

    let mut blobs_requested = BTreeSet::new();
    if !regions_requested.is_empty() {
        let sizes = store
            .tree_node_sizes(history_id, TreeTable::Region, &regions_requested)
            .await?;
        require_loaded(&regions_requested, &sizes, "region tree node")?;
        for batch in node_batches(&sizes)? {
            let regions = store
                .tree_nodes(history_id, TreeTable::Region, &batch)
                .await?;
            require_loaded(&batch, &regions, "region tree node")?;
            for (hash, node) in regions {
                for child in region_children(hash, &node)? {
                    if !have_blobs.contains(&child) {
                        blobs_requested.insert(child);
                    }
                }
                write_record(
                    out,
                    &ObjectRecord::Region {
                        hash: RegionHash::new(hash),
                        payload: node,
                    },
                )?;
            }
        }
    }

    append_blobs(store, history_id, &blobs_requested, out).await
}

fn record_encoded_len(record: &ObjectRecord) -> std::result::Result<usize, Failure> {
    if let Some(payload_len) = record.payload_len() {
        let payload_u64 = u64::try_from(payload_len)
            .map_err(|_| response_too_large(String::from("object payload length overflow")))?;
        if payload_u64 > MAX_OBJECT_LEN {
            return Err(response_too_large(format!(
                "object payload of {payload_u64} bytes exceeds cap {MAX_OBJECT_LEN}"
            )));
        }
        // Content record layout: variant tag, 32-byte hash, payload length
        // varint, and payload bytes. Computing it from the length avoids
        // walking a multi-megabyte payload once to size and again to encode.
        return 1usize
            .checked_add(32)
            .and_then(|len| len.checked_add(postcard::varint::bytes_to_encode(payload_u64)))
            .and_then(|len| len.checked_add(payload_len))
            .ok_or_else(|| response_too_large(String::from("object record length overflow")));
    }
    postcard::serialized_size(record)
        .map_err(|err| storage_failure(format!("encoding object record failed: {err}")))
}

fn write_record(out: &mut Vec<u8>, record: &ObjectRecord) -> std::result::Result<(), Failure> {
    let record_len = record_encoded_len(record)?;
    let total = out.len().checked_add(record_len).ok_or_else(|| {
        response_too_large(format!("fetch response exceeds {MAX_RESPONSE_LEN} bytes"))
    })?;
    if total > MAX_RESPONSE_LEN {
        return Err(response_too_large(format!(
            "fetch response exceeds {MAX_RESPONSE_LEN} bytes"
        )));
    }
    // Grow geometrically, but never reserve capacity beyond the response
    // cap, so an oversized fetch cannot over-allocate past the Workers
    // memory budget.
    if total > out.capacity() {
        let capacity = out
            .capacity()
            .saturating_mul(2)
            .max(total)
            .min(MAX_RESPONSE_LEN);
        out.reserve_exact(capacity - out.len());
    }
    postcard::to_extend(record, out)
        .map_err(|err| storage_failure(format!("encoding object record failed: {err}")))?;
    Ok(())
}

async fn fetch_stream<S: FetchStore>(
    store: &S,
    organization: &str,
    name: &str,
    request: &FetchRequest,
) -> std::result::Result<Vec<u8>, Failure> {
    let parsed = parse_fetch(request)?;
    let repository = store
        .repository(organization, name)
        .await?
        .ok_or_else(|| repository_not_found(organization, name))?;
    if parsed.want.is_empty() {
        return Ok(Vec::new());
    }

    let refs = store.refs(&repository).await?;
    let ref_tips: BTreeSet<Hash> = refs.iter().map(|entry| entry.commit).collect();

    // Wants must be reachable from this repository's refs. Clients normally
    // want advertised ref tips, which are reachable by definition and skip
    // walking the full ref-tip closure.
    let allowed = if parsed.want.is_subset(&ref_tips) {
        None
    } else {
        let closure = store
            .closure(&repository.history_id, &ref_tips, closure_too_large)
            .await?;
        if let Some(&want) = parsed.want.iter().find(|hash| !closure.contains(*hash)) {
            return Err(commit_not_found(want, organization, name));
        }
        Some(closure)
    };

    // A want already in `have` covers its whole closure, so there is nothing
    // to send and no closure walk is needed.
    if parsed.want.is_subset(&parsed.have) {
        return Ok(Vec::new());
    }

    // Only subtract `have` commits the repository can prove it owns: the
    // ref closure when wants needed validation, or the wanted closure plus
    // exact ref tips otherwise. Ignoring other `have` hashes can only
    // re-send objects, never omit a wanted one, and avoids walking every
    // ref tip for an untrusted `have` list.
    let (want_closure, have_reachable): (Option<BTreeSet<Hash>>, BTreeSet<Hash>) =
        if let Some(allowed) = &allowed {
            (None, parsed.have.intersection(allowed).copied().collect())
        } else {
            let closure = store
                .closure(&repository.history_id, &parsed.want, closure_too_large)
                .await?;
            let mut known: BTreeSet<Hash> = closure.union(&ref_tips).copied().collect();
            let unknown: BTreeSet<Hash> = parsed.have.difference(&known).copied().collect();
            if !unknown.is_empty() {
                // A remote-tracking ref can point at an ancestor of another
                // ref tip rather than the wanted branch. Only pay for the
                // full ref closure when the client offered a stored commit
                // outside the wanted closure, so stale or synthetic hashes
                // still avoid the walk.
                let existing = store.commits(&repository.history_id, &unknown).await?;
                if !existing.is_empty() {
                    known.extend(
                        store
                            .closure(&repository.history_id, &ref_tips, closure_too_large)
                            .await?,
                    );
                }
            }
            (
                Some(closure),
                parsed.have.intersection(&known).copied().collect(),
            )
        };

    let have_closure = store
        .closure(&repository.history_id, &have_reachable, closure_too_large)
        .await?;
    if parsed.want.is_subset(&have_closure) {
        return Ok(Vec::new());
    }
    let want_closure = match want_closure {
        Some(closure) => closure,
        None => {
            store
                .closure(&repository.history_id, &parsed.want, closure_too_large)
                .await?
        }
    };
    let serve_commits: BTreeSet<Hash> = want_closure.difference(&have_closure).copied().collect();
    if serve_commits.is_empty() {
        return Ok(Vec::new());
    }

    // Only the have seed commits (ref targets and graph tips) anchor tree
    // subtraction; walking every commit in the have closure would make an
    // incremental fetch pay for the entire history on every request.
    let have_seeds = store
        .commits(&repository.history_id, &have_reachable)
        .await?;
    require_loaded(&have_reachable, &have_seeds, "commit")?;
    let have_tree_roots: BTreeSet<Hash> = have_seeds.values().map(|row| row.root).collect();
    let have_trees = collect_have_trees(store, &repository.history_id, have_tree_roots).await?;

    let commit_rows = store
        .commits(&repository.history_id, &serve_commits)
        .await?;
    require_loaded(&serve_commits, &commit_rows, "commit")?;
    let mut parents = store
        .parents(&repository.history_id, &serve_commits)
        .await?;
    for list in parents.values_mut() {
        list.sort_unstable();
        list.dedup();
    }

    let tree_roots: BTreeSet<Hash> = commit_rows.values().map(|row| row.root).collect();
    let mut out = Vec::new();
    for hash in &serve_commits {
        let row = commit_rows
            .get(hash)
            .ok_or_else(|| storage_failure("commit disappeared"))?;
        let parent_list = parents.get(hash).map_or(&[][..], Vec::as_slice);
        let record = ObjectRecord::Commit(CommitRecord {
            id: CommitId(*hash),
            created_at_ms: row.created_at_ms,
            parents: parent_list.iter().copied().map(CommitId).collect(),
            root: RootHash::new(row.root),
        });
        write_record(&mut out, &record)?;
    }
    append_want_objects(
        store,
        &repository.history_id,
        &tree_roots,
        &have_trees,
        &mut out,
    )
    .await?;
    Ok(out)
}

/// `GET /v1/repos/:organization/:name/info/refs`: advertise the repository's
/// refs for fetch.
pub async fn info_refs(_: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_failure(err).respond(),
    };
    let Some(organization) = ctx.param("organization").cloned() else {
        return repository_not_found("", "").respond();
    };
    let Some(name) = ctx.param("name").cloned() else {
        return repository_not_found("", "").respond();
    };
    console_log!("GET /v1/repos/{organization}/{name}/info/refs");
    let store = D1FetchStore { db: &db };
    match advertisement(&store, &organization, &name).await {
        Ok(advertisement) => {
            let mut response = Response::from_json(&advertisement)?;
            response.headers_mut().set("cache-control", "no-cache")?;
            Ok(response)
        }
        Err(failure) => failure.respond(),
    }
}

/// `POST /v1/repos/:organization/:name/fetch`: stream the object closure of
/// the wanted commits, subtracting what the client already has.
pub async fn fetch(mut req: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_failure(err).respond(),
    };
    let Some(organization) = ctx.param("organization").cloned() else {
        return repository_not_found("", "").respond();
    };
    let Some(name) = ctx.param("name").cloned() else {
        return repository_not_found("", "").respond();
    };
    if let Some(length) = req.headers().get("content-length")?
        && length
            .trim()
            .parse::<usize>()
            .is_ok_and(|length| length > MAX_FETCH_BODY_BYTES)
    {
        return request_too_large(format!(
            "fetch request body exceeds cap {MAX_FETCH_BODY_BYTES} bytes"
        ))
        .respond();
    }
    let stream = match req.stream() {
        Ok(stream) => stream,
        Err(err) => {
            return bad_request(format!("could not read fetch request body: {err}")).respond();
        }
    };
    let bytes = match read_body_bounded(stream, MAX_FETCH_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(failure) => return failure.respond(),
    };
    let body = match parse_fetch_body(&bytes) {
        Ok(body) => body,
        Err(failure) => return failure.respond(),
    };
    console_log!("POST /v1/repos/{organization}/{name}/fetch");
    let store = D1FetchStore { db: &db };
    match fetch_stream(&store, &organization, &name, &body).await {
        Ok(bytes) => {
            let mut response = Response::from_bytes(bytes)?;
            let headers = response.headers_mut();
            headers.set("content-type", "application/octet-stream")?;
            headers.set("cache-control", "no-cache")?;
            Ok(response)
        }
        Err(failure) => failure.respond(),
    }
}

// --- Push -----------------------------------------------------------------

/// Storage operations the push endpoint needs beyond the read-side trait.
trait PushStore: FetchStore {
    async fn blobs_exist(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeSet<Hash>, Failure>;

    async fn region_sizes(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, u64>, Failure>;

    async fn apply_push(
        &mut self,
        repository: &Repository,
        writes: &PushWrites,
    ) -> std::result::Result<(), Failure>;
}

/// One parsed compare-and-swap ref command from the commands record.
#[derive(Debug, Clone)]
struct ParsedPushCommand {
    name: Ref,
    old: Option<Hash>,
    new: Option<Hash>,
    force: bool,
}

/// A verified push object stream: commands plus content-addressed objects.
#[derive(Debug, Default)]
struct ParsedPush {
    commands: Vec<ParsedPushCommand>,
    commits: BTreeMap<Hash, Commit>,
    roots: BTreeMap<Hash, Vec<u8>>,
    dims: BTreeMap<Hash, Vec<u8>>,
    regions: BTreeMap<Hash, Vec<u8>>,
    blobs: BTreeMap<Hash, Vec<u8>>,
}

/// All writes one accepted push applies in one transaction.
#[derive(Debug, Default)]
struct PushWrites {
    blobs: Vec<(Hash, Vec<u8>)>,
    roots: Vec<(Hash, Vec<u8>)>,
    dims: Vec<(Hash, Vec<u8>)>,
    regions: Vec<(Hash, Vec<u8>)>,
    region_sizes: Vec<(Hash, u64)>,
    dim_sizes: Vec<(Hash, u64)>,
    commits: Vec<(Hash, Commit, Vec<Hash>)>,
    commands: Vec<PushCommandWrite>,
}

/// Project how many statements [`PushStore::apply_push`] will send in its
/// single batch: one guard and one ref write per command, one insert per
/// object or cached size row, and one insert per commit parent edge.
fn push_statement_count(writes: &PushWrites) -> usize {
    let parents = writes
        .commits
        .iter()
        .map(|(_, _, parents)| parents.len())
        .fold(0, usize::saturating_add);
    writes
        .commands
        .len()
        .saturating_mul(2)
        .saturating_add(writes.blobs.len())
        .saturating_add(writes.roots.len())
        .saturating_add(writes.dims.len())
        .saturating_add(writes.regions.len())
        .saturating_add(writes.region_sizes.len())
        .saturating_add(writes.dim_sizes.len())
        .saturating_add(writes.commits.len())
        .saturating_add(parents)
}

fn check_push_statement_budget(writes: &PushWrites) -> std::result::Result<(), Failure> {
    let statements = push_statement_count(writes);
    if statements > MAX_PUSH_STATEMENTS {
        return Err(validation_failure(
            "payload_too_large",
            format!("push requires {statements} statements, exceeding cap {MAX_PUSH_STATEMENTS}"),
        ));
    }
    Ok(())
}

/// One ref move written by [`PushStore::apply_push`].
#[derive(Debug, Clone)]
struct PushCommandWrite {
    name: Ref,
    old: Option<Hash>,
    new: Option<Hash>,
}

/// One ref result in a successful push report.
#[derive(Debug, Serialize)]
struct PushResultRef {
    name: String,
    commit: Option<String>,
    previous: Option<String>,
}

/// Successful push response body.
#[derive(Debug, Serialize)]
struct PushReport {
    refs: Vec<PushResultRef>,
}

/// `POST {base}/push` commands record JSON.
#[derive(Debug, Deserialize)]
struct PushCommandsBody {
    commands: Vec<WirePushCommand>,
}

/// One command in the on-wire commands record.
#[derive(Debug, Deserialize)]
struct WirePushCommand {
    #[serde(rename = "ref")]
    name: String,
    old: Option<String>,
    new: Option<String>,
    #[serde(default)]
    force: bool,
}

const fn validation_failure(code: &'static str, message: String) -> Failure {
    Failure {
        status: 422,
        error: ApiError { code, message },
    }
}

const fn conflict_failure(code: &'static str, message: String) -> Failure {
    Failure {
        status: 409,
        error: ApiError { code, message },
    }
}

fn ref_not_found(name: &Ref) -> Failure {
    Failure {
        status: 404,
        error: ApiError {
            code: "ref_not_found",
            message: format!("remote ref {name} does not exist"),
        },
    }
}

fn unauthorized() -> Failure {
    Failure {
        status: 401,
        error: ApiError {
            code: "unauthorized",
            message: String::from("sign-in is required"),
        },
    }
}

fn not_organization_member(organization: &str) -> Failure {
    Failure {
        status: 403,
        error: ApiError {
            code: "not_organization_member",
            message: format!("you are not a member of organization {organization:?}"),
        },
    }
}

fn parse_ref_name(raw: &str) -> std::result::Result<RefName, Failure> {
    RefName::parse(raw).map_err(|err| {
        validation_failure("invalid_ref", format!("invalid ref name {raw:?}: {err}"))
    })
}

fn parse_push_ref(raw: &str) -> std::result::Result<Ref, Failure> {
    let parsed = if let Ok(full) = Ref::from_full(raw) {
        full
    } else if raw.starts_with("refs/") {
        return Err(validation_failure(
            "invalid_ref",
            format!("invalid ref name {raw:?}"),
        ));
    } else if let Some(rest) = raw.strip_prefix("heads/") {
        Ref::branch(parse_ref_name(rest)?)
    } else if let Some(rest) = raw.strip_prefix("tags/") {
        Ref::tag(parse_ref_name(rest)?)
    } else {
        Ref::branch(parse_ref_name(raw)?)
    };
    if parsed.kind == RefKind::Remote {
        return Err(validation_failure(
            "invalid_ref",
            format!("remote-tracking ref {parsed} cannot be pushed"),
        ));
    }
    Ok(parsed)
}

fn parse_command_hash(
    raw: Option<&str>,
    field: &str,
    reference: &Ref,
) -> std::result::Result<Option<Hash>, Failure> {
    raw.map(|value| {
        parse_hash(value).ok_or_else(|| {
            validation_failure(
                "invalid_hash",
                format!("{field} hash {value:?} for ref {reference} is invalid"),
            )
        })
    })
    .transpose()
}

fn parse_commands(payload: &[u8]) -> std::result::Result<Vec<ParsedPushCommand>, Failure> {
    let body: PushCommandsBody = serde_json::from_slice(payload).map_err(|err| {
        validation_failure(
            "invalid_commands",
            format!("invalid push commands record: {err}"),
        )
    })?;
    if body.commands.is_empty() {
        return Err(validation_failure(
            "invalid_commands",
            String::from("push commands record is empty"),
        ));
    }
    if body.commands.len() > MAX_LIST_HASHES {
        return Err(invalid_list(
            "commands record",
            "commands",
            body.commands.len(),
        ));
    }
    let mut seen = BTreeSet::new();
    let mut commands = Vec::with_capacity(body.commands.len());
    for raw in body.commands {
        let name = parse_push_ref(&raw.name)?;
        if !seen.insert(name.clone()) {
            return Err(validation_failure(
                "invalid_commands",
                format!("push commands name {name} more than once"),
            ));
        }
        let old = parse_command_hash(raw.old.as_deref(), "old", &name)?;
        let new = parse_command_hash(raw.new.as_deref(), "new", &name)?;
        commands.push(ParsedPushCommand {
            name,
            old,
            new,
            force: raw.force,
        });
    }
    Ok(commands)
}

fn verify_blob(hash: Hash, payload: &[u8]) -> std::result::Result<(), Failure> {
    verify_chunk_hash(ChunkHash::new(hash), payload)
        .map_err(|err| validation_failure("invalid_blob", format!("blob {} {err}", hex_hash(hash))))
}

fn decode_push_commit(record: CommitRecord) -> std::result::Result<Commit, Failure> {
    let CommitRecord {
        id,
        created_at_ms,
        parents,
        root,
    } = record;
    if parents.len() > 1 {
        return Err(validation_failure(
            "merge_commit",
            format!(
                "commit {id} has {} parents; merge commits are not supported",
                parents.len()
            ),
        ));
    }
    if parents.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(validation_failure(
            "invalid_commit",
            String::from("commit parents must be strictly ascending (sorted and unique)"),
        ));
    }
    if created_at_ms > MAX_SAFE_TIMESTAMP_MS {
        return Err(validation_failure(
            "invalid_commit",
            format!(
                "commit {id} created_at_ms {created_at_ms} exceeds the safe range {MAX_SAFE_TIMESTAMP_MS}"
            ),
        ));
    }
    let derived = commit_hash(&parents, created_at_ms, root);
    if derived != id {
        return Err(validation_failure(
            "commit_hash_mismatch",
            format!("commit {id} does not match its content hash {derived}"),
        ));
    }
    Ok(Commit::new(id, created_at_ms, parents, root))
}

fn decode_node_record<T>(
    kind: &str,
    hash: Hash,
    payload: Vec<u8>,
    decode: impl FnOnce(&[u8]) -> std::result::Result<T, sekai_storage::TreeError>,
) -> std::result::Result<(Hash, Vec<u8>), Failure> {
    decode(&payload).map_err(|err| {
        validation_failure(
            "invalid_tree_node",
            format!("invalid {kind} tree node {}: {err}", hex_hash(hash)),
        )
    })?;
    Ok((hash, payload))
}

fn check_push_payload_len(hash: Hash, len: usize) -> std::result::Result<(), Failure> {
    let len_raw = u64::try_from(len).map_err(|_| {
        validation_failure(
            "payload_too_large",
            String::from("object payload length overflow"),
        )
    })?;
    if len_raw > MAX_OBJECT_LEN {
        return Err(validation_failure(
            "payload_too_large",
            format!(
                "object {} payload of {len_raw} bytes exceeds cap {MAX_OBJECT_LEN}",
                hex_hash(hash)
            ),
        ));
    }
    Ok(())
}

fn take_push_record(input: &[u8]) -> std::result::Result<(ObjectRecord, &[u8]), Failure> {
    postcard::take_from_bytes::<ObjectRecord>(input).map_err(
        |err: DeserializerError<UnexpectedEnd, core::convert::Infallible>| match err {
            DeserializerError::Decode(DecodeError::Pop(UnexpectedEnd)) => validation_failure(
                "truncated_stream",
                String::from("truncated push object stream record"),
            ),
            other => validation_failure(
                "invalid_stream",
                format!("invalid push object stream record: {other}"),
            ),
        },
    )
}

fn parse_push_body(body: &[u8]) -> std::result::Result<ParsedPush, Failure> {
    if body.len() > MAX_RESPONSE_LEN {
        return Err(Failure {
            status: 413,
            error: ApiError {
                code: "payload_too_large",
                message: format!("push body exceeds the {MAX_RESPONSE_LEN} byte cap"),
            },
        });
    }
    if body.is_empty() {
        return Err(validation_failure(
            "invalid_stream",
            String::from("push body has no commands record"),
        ));
    }
    let mut parsed = ParsedPush::default();
    let (first, mut remaining) = take_push_record(body)?;
    let ObjectRecord::Commands(commands) = first else {
        return Err(validation_failure(
            "invalid_stream",
            String::from("push body must start with a commands record"),
        ));
    };
    parsed.commands = parse_commands(commands.as_bytes())?;
    while !remaining.is_empty() {
        let (record, rest) = take_push_record(remaining)?;
        remaining = rest;
        match record {
            ObjectRecord::Commands(_) => {
                return Err(validation_failure(
                    "invalid_commands",
                    String::from("push body carries more than one commands record"),
                ));
            }
            ObjectRecord::Blob { hash, payload } => {
                let raw_hash = *hash.as_bytes();
                check_push_payload_len(raw_hash, payload.len())?;
                verify_blob(raw_hash, &payload)?;
                parsed.blobs.entry(raw_hash).or_insert(payload);
            }
            ObjectRecord::Root { hash, payload } => {
                let raw_hash = *hash.as_bytes();
                check_push_payload_len(raw_hash, payload.len())?;
                let entry = decode_node_record("root", raw_hash, payload, |bytes| {
                    RootNode::decode(bytes, hash).map(|_| ())
                })?;
                parsed.roots.entry(entry.0).or_insert(entry.1);
            }
            ObjectRecord::Dim { hash, payload } => {
                let raw_hash = *hash.as_bytes();
                check_push_payload_len(raw_hash, payload.len())?;
                let entry = decode_node_record("dim", raw_hash, payload, |bytes| {
                    DimNode::decode(bytes, hash).map(|_| ())
                })?;
                parsed.dims.entry(entry.0).or_insert(entry.1);
            }
            ObjectRecord::Region { hash, payload } => {
                let raw_hash = *hash.as_bytes();
                check_push_payload_len(raw_hash, payload.len())?;
                let entry = decode_node_record("region", raw_hash, payload, |bytes| {
                    RegionNode::decode(bytes, hash).map(|_| ())
                })?;
                parsed.regions.entry(entry.0).or_insert(entry.1);
            }
            ObjectRecord::Commit(record) => {
                let commit = decode_push_commit(record)?;
                parsed.commits.entry(commit.id.0).or_insert(commit);
            }
        }
    }
    Ok(parsed)
}

async fn require_stored_commits<S: PushStore>(
    store: &S,
    history_id: &Uuid,
    needed: &BTreeSet<Hash>,
    incoming: &BTreeMap<Hash, Commit>,
) -> std::result::Result<(), Failure> {
    let missing: BTreeSet<Hash> = needed
        .iter()
        .copied()
        .filter(|hash| !incoming.contains_key(hash))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let stored = store.commits(history_id, &missing).await?;
    if let Some(hash) = missing.iter().find(|hash| !stored.contains_key(*hash)) {
        return Err(validation_failure(
            "missing_object",
            format!(
                "push references missing commit {}; fetch or push its history first",
                hex_hash(*hash)
            ),
        ));
    }
    Ok(())
}

async fn validate_push_objects<S: PushStore>(
    store: &S,
    history_id: &Uuid,
    parsed: &ParsedPush,
) -> std::result::Result<(), Failure> {
    let mut all_parents = BTreeSet::new();
    let mut needed_roots = BTreeSet::new();
    for commit in parsed.commits.values() {
        for parent in &commit.parents {
            all_parents.insert(parent.0);
        }
        let root = *commit.root.as_bytes();
        if !parsed.roots.contains_key(&root) {
            needed_roots.insert(root);
        }
    }
    require_stored_commits(store, history_id, &all_parents, &parsed.commits).await?;
    if !needed_roots.is_empty() {
        let stored = store
            .tree_node_sizes(history_id, TreeTable::Root, &needed_roots)
            .await?;
        if let Some(hash) = needed_roots.iter().find(|hash| !stored.contains_key(*hash)) {
            return Err(validation_failure(
                "missing_object",
                format!("push references missing root tree node {}", hex_hash(*hash)),
            ));
        }
    }

    let mut needed_dims = BTreeSet::new();
    for (hash, bytes) in &parsed.roots {
        let node = RootNode::decode(bytes, RootHash::new(*hash)).map_err(|err| {
            validation_failure(
                "invalid_tree_node",
                format!("invalid root tree node {}: {err}", hex_hash(*hash)),
            )
        })?;
        for entry in node.entries() {
            let child = *entry.hash().as_bytes();
            if !parsed.dims.contains_key(&child) {
                needed_dims.insert(child);
            }
        }
    }
    if !needed_dims.is_empty() {
        let stored = store
            .tree_node_sizes(history_id, TreeTable::Dim, &needed_dims)
            .await?;
        if let Some(hash) = needed_dims.iter().find(|hash| !stored.contains_key(*hash)) {
            return Err(validation_failure(
                "missing_object",
                format!("push references missing dim tree node {}", hex_hash(*hash)),
            ));
        }
    }

    let mut needed_regions = BTreeSet::new();
    for (hash, bytes) in &parsed.dims {
        let node = DimNode::decode(bytes, DimHash::new(*hash)).map_err(|err| {
            validation_failure(
                "invalid_tree_node",
                format!("invalid dim tree node {}: {err}", hex_hash(*hash)),
            )
        })?;
        for entry in node.entries() {
            let child = *entry.hash().as_bytes();
            if !parsed.regions.contains_key(&child) {
                needed_regions.insert(child);
            }
        }
    }
    if !needed_regions.is_empty() {
        let stored = store
            .tree_node_sizes(history_id, TreeTable::Region, &needed_regions)
            .await?;
        if let Some(hash) = needed_regions
            .iter()
            .find(|hash| !stored.contains_key(*hash))
        {
            return Err(validation_failure(
                "missing_object",
                format!(
                    "push references missing region tree node {}",
                    hex_hash(*hash)
                ),
            ));
        }
    }

    let mut needed_blobs = BTreeSet::new();
    for (hash, bytes) in &parsed.regions {
        let node = RegionNode::decode(bytes, RegionHash::new(*hash)).map_err(|err| {
            validation_failure(
                "invalid_tree_node",
                format!("invalid region tree node {}: {err}", hex_hash(*hash)),
            )
        })?;
        for entry in node.entries() {
            let child = *entry.hash.as_bytes();
            if !parsed.blobs.contains_key(&child) {
                needed_blobs.insert(child);
            }
        }
    }
    if !needed_blobs.is_empty() {
        let stored = store.blobs_exist(history_id, &needed_blobs).await?;
        if let Some(hash) = needed_blobs.iter().find(|hash| !stored.contains(*hash)) {
            return Err(validation_failure(
                "missing_object",
                format!("push references missing blob {}", hex_hash(*hash)),
            ));
        }
    }

    // Every new tip must be present in either the incoming stream or store.
    let mut target_commits = BTreeSet::new();
    for command in &parsed.commands {
        if let Some(new) = command.new {
            target_commits.insert(new);
        }
    }
    require_stored_commits(store, history_id, &target_commits, &parsed.commits).await?;
    Ok(())
}

async fn is_ancestor_server<S: PushStore>(
    store: &S,
    history_id: &Uuid,
    incoming: &BTreeMap<Hash, Commit>,
    ancestor: Hash,
    descendant: Hash,
) -> std::result::Result<bool, Failure> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![descendant];
    let mut stored_roots = BTreeSet::new();
    while let Some(hash) = stack.pop() {
        if hash == ancestor {
            return Ok(true);
        }
        if !seen.insert(hash) {
            continue;
        }
        if seen.len() > MAX_CLOSURE_COMMITS {
            return Err(push_closure_too_large());
        }
        if let Some(commit) = incoming.get(&hash) {
            stack.extend(commit.parents.iter().map(|parent| parent.0));
        } else {
            stored_roots.insert(hash);
        }
    }
    if stored_roots.is_empty() {
        return Ok(false);
    }
    let closure = store
        .closure(history_id, &stored_roots, push_closure_too_large)
        .await?;
    Ok(closure.contains(&ancestor))
}

/// Cached sizes for the new region and dimension nodes one push writes.
#[derive(Debug, Default)]
struct PushSizes {
    regions: BTreeMap<Hash, u64>,
    dims: BTreeMap<Hash, u64>,
}

fn sum_sizes(
    hashes: &BTreeSet<Hash>,
    sizes: &BTreeMap<Hash, u64>,
    what: &str,
) -> std::result::Result<u64, Failure> {
    let mut total = 0u64;
    for hash in hashes {
        let size = sizes.get(hash).copied().ok_or_else(|| {
            storage_failure(format!("missing {what} size for {}", hex_hash(*hash)))
        })?;
        total = total
            .checked_add(size)
            .ok_or_else(|| storage_failure("snapshot object size overflow"))?;
    }
    Ok(total)
}

/// Sum the distinct chunk payload bytes behind each new region and dimension
/// node, reusing stored size rows for objects an incremental push omitted.
async fn compute_push_sizes<S: PushStore>(
    store: &S,
    history_id: &Uuid,
    parsed: &ParsedPush,
) -> std::result::Result<PushSizes, Failure> {
    let mut blob_sizes = BTreeMap::new();
    for (hash, payload) in &parsed.blobs {
        let size = u64::try_from(payload.len())
            .map_err(|_| storage_failure("blob payload length overflow"))?;
        blob_sizes.insert(*hash, size);
    }
    let mut region_blobs: BTreeMap<Hash, BTreeSet<Hash>> = BTreeMap::new();
    let mut needed_blobs = BTreeSet::new();
    for (hash, node) in &parsed.regions {
        let blobs = region_blob_hashes(*hash, node).map_err(|err| {
            storage_failure(format!("region tree {} is invalid: {err}", hex_hash(*hash)))
        })?;
        needed_blobs.extend(blobs.iter().copied());
        region_blobs.insert(*hash, blobs);
    }
    let missing_blobs: BTreeSet<Hash> = needed_blobs
        .iter()
        .filter(|hash| !blob_sizes.contains_key(*hash))
        .copied()
        .collect();
    if !missing_blobs.is_empty() {
        let stored = store.blob_sizes(history_id, &missing_blobs).await?;
        require_loaded(&missing_blobs, &stored, "blob")?;
        for (hash, size) in stored {
            let size =
                u64::try_from(size).map_err(|_| storage_failure("stored blob size overflow"))?;
            blob_sizes.insert(hash, size);
        }
    }
    let mut persisted_region_sizes = BTreeMap::new();
    for (hash, blobs) in &region_blobs {
        persisted_region_sizes.insert(*hash, sum_sizes(blobs, &blob_sizes, "blob")?);
    }
    let mut region_sizes = persisted_region_sizes.clone();
    // Legacy region sizes only contribute to new dimension sums. Persisting
    // them here could add one statement per referenced region and push a
    // large pre-migration snapshot past the atomic batch budget.

    let mut dim_regions: BTreeMap<Hash, BTreeSet<Hash>> = BTreeMap::new();
    let mut needed_regions = BTreeSet::new();
    for (hash, node) in &parsed.dims {
        let regions = dim_region_hashes(*hash, node).map_err(|err| {
            storage_failure(format!("dim tree {} is invalid: {err}", hex_hash(*hash)))
        })?;
        needed_regions.extend(regions.iter().copied());
        dim_regions.insert(*hash, regions);
    }
    let missing_regions: BTreeSet<Hash> = needed_regions
        .iter()
        .filter(|hash| !region_sizes.contains_key(*hash))
        .copied()
        .collect();
    if !missing_regions.is_empty() {
        let stored = store.region_sizes(history_id, &missing_regions).await?;
        region_sizes.extend(stored);
        let legacy: BTreeSet<Hash> = missing_regions
            .iter()
            .filter(|hash| !region_sizes.contains_key(*hash))
            .copied()
            .collect();
        if !legacy.is_empty() {
            let nodes = store
                .tree_nodes(history_id, TreeTable::Region, &legacy)
                .await?;
            require_loaded(&legacy, &nodes, "region tree node")?;
            let mut legacy_blobs: BTreeMap<Hash, BTreeSet<Hash>> = BTreeMap::new();
            let mut needed_legacy_blobs = BTreeSet::new();
            for (hash, node) in &nodes {
                let blobs = region_blob_hashes(*hash, node).map_err(|err| {
                    storage_failure(format!("region tree {} is invalid: {err}", hex_hash(*hash)))
                })?;
                needed_legacy_blobs.extend(blobs.iter().copied());
                legacy_blobs.insert(*hash, blobs);
            }
            let missing_blobs: BTreeSet<Hash> = needed_legacy_blobs
                .iter()
                .filter(|hash| !blob_sizes.contains_key(*hash))
                .copied()
                .collect();
            if !missing_blobs.is_empty() {
                let stored = store.blob_sizes(history_id, &missing_blobs).await?;
                require_loaded(&missing_blobs, &stored, "blob")?;
                for (hash, size) in stored {
                    let size = u64::try_from(size)
                        .map_err(|_| storage_failure("stored blob size overflow"))?;
                    blob_sizes.insert(hash, size);
                }
            }
            for (hash, blobs) in legacy_blobs {
                let size = sum_sizes(&blobs, &blob_sizes, "blob")?;
                region_sizes.insert(hash, size);
            }
        }
    }

    let mut dim_sizes = BTreeMap::new();
    for (hash, regions) in &dim_regions {
        dim_sizes.insert(*hash, sum_sizes(regions, &region_sizes, "region")?);
    }
    Ok(PushSizes {
        regions: persisted_region_sizes,
        dims: dim_sizes,
    })
}

async fn push_stream<S: PushStore>(
    store: &mut S,
    organization: &str,
    name: &str,
    parsed: ParsedPush,
) -> std::result::Result<PushReport, Failure> {
    let repository = store
        .repository(organization, name)
        .await?
        .ok_or_else(|| repository_not_found(organization, name))?;
    let refs = store.refs(&repository).await?;
    let ref_map: BTreeMap<String, Hash> = refs
        .into_iter()
        .map(|entry| (entry.name, entry.commit))
        .collect();

    validate_push_objects(store, &repository.history_id, &parsed).await?;

    for command in &parsed.commands {
        let full = command.name.full_name();
        let current = ref_map.get(&full).copied();
        if current != command.old {
            let expected = command.old.map_or_else(|| String::from("absent"), hex_hash);
            let actual = current.map_or_else(|| String::from("absent"), hex_hash);
            return Err(conflict_failure(
                "ref_changed",
                format!("ref {full} is {actual}, expected {expected}"),
            ));
        }
        match command.new {
            None => {
                if full == ACTIVE_FULL_REF {
                    return Err(conflict_failure(
                        "active_ref_protected",
                        format!("the active ref {full} cannot be deleted"),
                    ));
                }
                if current.is_none() {
                    return Err(ref_not_found(&command.name));
                }
            }
            Some(new) => {
                if let Some(old) = current
                    && old != new
                    && !command.force
                {
                    match command.name.kind {
                        RefKind::Tag => {
                            return Err(conflict_failure(
                                "not_continuing",
                                format!(
                                    "refusing to clobber existing tag {}; use force to replace it",
                                    command.name
                                ),
                            ));
                        }
                        RefKind::Branch | RefKind::Remote => {
                            let descendant = is_ancestor_server(
                                store,
                                &repository.history_id,
                                &parsed.commits,
                                old,
                                new,
                            )
                            .await?;
                            if !descendant {
                                return Err(conflict_failure(
                                    "not_continuing",
                                    format!(
                                        "new commit {} does not continue {} for ref {}",
                                        hex_hash(new),
                                        hex_hash(old),
                                        command.name
                                    ),
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    let results = parsed
        .commands
        .iter()
        .map(|command| PushResultRef {
            name: command.name.full_name(),
            commit: command.new.map(hex_hash),
            previous: command.old.map(hex_hash),
        })
        .collect();

    let mut commits: Vec<(Hash, Commit, Vec<Hash>)> = parsed
        .commits
        .values()
        .map(|commit| {
            let mut parents = commit.parents.clone();
            parents.sort();
            parents.dedup();
            (
                commit.id.0,
                commit.clone(),
                parents.into_iter().map(|parent| parent.0).collect(),
            )
        })
        .collect();
    commits.sort_by_key(|(hash, _, _)| *hash);
    let sizes = compute_push_sizes(store, &repository.history_id, &parsed).await?;

    let writes = PushWrites {
        blobs: parsed.blobs.into_iter().collect(),
        roots: parsed.roots.into_iter().collect(),
        dims: parsed.dims.into_iter().collect(),
        regions: parsed.regions.into_iter().collect(),
        region_sizes: sizes.regions.into_iter().collect(),
        dim_sizes: sizes.dims.into_iter().collect(),
        commits,
        commands: parsed
            .commands
            .iter()
            .map(|command| PushCommandWrite {
                name: command.name.clone(),
                old: command.old,
                new: command.new,
            })
            .collect(),
    };
    check_push_statement_budget(&writes)?;
    store.apply_push(&repository, &writes).await?;
    Ok(PushReport { refs: results })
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
) -> std::result::Result<D1PreparedStatement, Failure> {
    let values: Vec<JsValue> = binds
        .iter()
        .map(|bind| match bind {
            PushBind::Blob(value) => JsValue::from(&D1Type::Blob(value)),
            PushBind::Text(value) => JsValue::from(&D1Type::Text(value)),
            PushBind::Int(value) => JsValue::from_f64(*value as f64),
            PushBind::Null => JsValue::NULL,
        })
        .collect();
    db.prepare(sql).bind(&values).map_err(storage_failure)
}

/// Resolve the repository named by (?1, ?2) and whether user ?3 belongs to
/// its owning organization. A missing repository yields no row.
const SELECT_PUSH_ACCESS: &str = "\
SELECT EXISTS (
    SELECT 1
    FROM organization_members m
    WHERE m.organization_id = r.organization AND m.user_id = ?3
) AS is_member
FROM repositories r
JOIN organizations o ON o.id = r.organization
WHERE o.name = ?1 AND r.name = ?2";

#[derive(Deserialize)]
struct PushAccessRow {
    is_member: i64,
}

async fn require_push_access(
    db: &D1Database,
    organization: &str,
    name: &str,
    user_id: &Uuid,
) -> std::result::Result<(), Failure> {
    let row: Option<PushAccessRow> = db
        .prepare(SELECT_PUSH_ACCESS)
        .bind_refs(&[
            D1Type::Text(organization),
            D1Type::Text(name),
            D1Type::Blob(user_id.as_bytes()),
        ])
        .map_err(storage_failure)?
        .first(None)
        .await
        .map_err(storage_failure)?;
    match row {
        None => Err(repository_not_found(organization, name)),
        Some(row) if row.is_member == 0 => Err(not_organization_member(organization)),
        Some(_) => Ok(()),
    }
}

/// `POST /v1/repos/:organization/:name/push`: verify the object stream and
/// apply all compare-and-swap ref commands atomically. Writes require a
/// signed-in member of the owning organization.
pub async fn push(mut req: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    if !origin::csrf_allows(&req, &ctx.data)? {
        return ApiError::invalid_origin().respond(403);
    }
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_failure(err).respond(),
    };
    let Some(user_id) = auth::current_user_id(&req, &ctx.env, &db).await? else {
        return unauthorized().respond();
    };
    let Some(organization) = ctx.param("organization").cloned() else {
        return repository_not_found("", "").respond();
    };
    let Some(name) = ctx.param("name").cloned() else {
        return repository_not_found("", "").respond();
    };
    if let Err(failure) = require_push_access(&db, &organization, &name, &user_id).await {
        return failure.respond();
    }
    if let Some(length) = req.headers().get("content-length")?
        && length
            .trim()
            .parse::<usize>()
            .is_ok_and(|length| length > MAX_RESPONSE_LEN)
    {
        return request_too_large(format!(
            "push request body exceeds cap {MAX_RESPONSE_LEN} bytes"
        ))
        .respond();
    }
    let stream = match req.stream() {
        Ok(stream) => stream,
        Err(err) => {
            return bad_request(format!("could not read push request body: {err}")).respond();
        }
    };
    let body = match read_body_bounded(stream, MAX_RESPONSE_LEN).await {
        Ok(body) => body,
        Err(failure) => return failure.respond(),
    };
    console_log!("POST /v1/repos/{organization}/{name}/push: user={user_id}");
    let parsed = match parse_push_body(&body) {
        Ok(parsed) => parsed,
        Err(failure) => return failure.respond(),
    };
    // Release the raw body before building D1 bindings for the parsed objects.
    drop(body);
    let mut store = D1FetchStore { db: &db };
    match push_stream(&mut store, &organization, &name, parsed).await {
        Ok(report) => Response::from_json(&report),
        Err(failure) => failure.respond(),
    }
}

#[derive(Deserialize)]
struct HashRow {
    hash: Vec<u8>,
}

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
const REF_CHANGED_GUARD_MARKER: &str = "sekai push ref changed";
const GUARD_REF: &str = "\
SELECT CASE
    WHEN (SELECT commit_hash FROM refs WHERE repository_id = ?1 AND name = ?2) IS ?3
    THEN 1
    ELSE json_extract('{}', 'sekai push ref changed')
END";

fn is_ref_changed_message(message: &str) -> bool {
    message.contains(REF_CHANGED_GUARD_MARKER)
}
const INSERT_REF: &str = "\
INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
VALUES (?1, ?2, ?3, ?4, ?5)";
const UPDATE_REF: &str = "\
UPDATE refs SET commit_hash = ?1 WHERE repository_id = ?2 AND name = ?3";
const DELETE_REF: &str = "\
DELETE FROM refs WHERE repository_id = ?1 AND name = ?2";

async fn stored_tree_sizes(
    db: &D1Database,
    history_id: &Uuid,
    table: &str,
    hashes: &BTreeSet<Hash>,
) -> std::result::Result<BTreeMap<Hash, u64>, Failure> {
    let mut out = BTreeMap::new();
    let all: Vec<Hash> = hashes.iter().copied().collect();
    let statements = hash_statements(history_id, &all, |count| {
        format!(
            "SELECT hash, bytes AS size FROM {table} \
             WHERE history_id = ? AND hash IN ({})",
            placeholders(count)
        )
    });
    let rows: Vec<HashSizeDbRow> = query_rows_batched(db, &statements).await?;
    for row in rows {
        let hash = hash_from_vec(row.hash)?;
        let size =
            u64::try_from(row.size).map_err(|_| storage_failure("stored tree size is negative"))?;
        out.insert(hash, size);
    }
    Ok(out)
}

impl PushStore for D1FetchStore<'_> {
    async fn blobs_exist(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeSet<Hash>, Failure> {
        let mut out = BTreeSet::new();
        let all: Vec<Hash> = hashes.iter().copied().collect();
        for chunk in all.chunks(QUERY_BATCH) {
            let sql = format!(
                "SELECT hash FROM blobs WHERE history_id = ? AND hash IN ({})",
                placeholders(chunk.len())
            );
            let mut binds = Vec::with_capacity(chunk.len() + 1);
            binds.push(D1Type::Blob(history_id.as_bytes()));
            for hash in chunk {
                binds.push(D1Type::Blob(&hash[..]));
            }
            let rows: Vec<HashRow> = query_rows(self.db, &sql, &binds).await?;
            for row in rows {
                out.insert(hash_from_vec(row.hash)?);
            }
        }
        Ok(out)
    }

    async fn region_sizes(
        &self,
        history_id: &Uuid,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, u64>, Failure> {
        stored_tree_sizes(self.db, history_id, "region_tree_sizes", hashes).await
    }

    async fn apply_push(
        &mut self,
        repository: &Repository,
        writes: &PushWrites,
    ) -> std::result::Result<(), Failure> {
        let history = repository.history_id.as_bytes();
        let repo = repository.id.as_bytes();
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
            let bytes = i64::try_from(*bytes)
                .map_err(|_| storage_failure("region tree size overflows SQLite integer"))?;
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
            let bytes = i64::try_from(*bytes)
                .map_err(|_| storage_failure("dim tree size overflows SQLite integer"))?;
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
                .map_err(|_| storage_failure("commit timestamp out of range"))?;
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

        let now = super::auth::now_millis();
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
                            PushBind::Int(now),
                        ],
                    )?);
                }
            }
        }

        if statements.len() > MAX_PUSH_STATEMENTS {
            return Err(validation_failure(
                "payload_too_large",
                format!(
                    "push requires {} statements, exceeding cap {MAX_PUSH_STATEMENTS}",
                    statements.len()
                ),
            ));
        }
        match self.db.batch(statements).await {
            Ok(_) => Ok(()),
            Err(err) => {
                // `GUARD_REF` aborts a conflicting CAS by raising SQLite's
                // bad-JSON-path error from json_extract(), the only
                // batch-level failure signal D1 exposes. The path marker
                // isolates that abort from unrelated statement failures.
                let message = err.to_string();
                let guard_aborted = is_ref_changed_message(&message)
                    || matches!(
                        &err,
                        worker::Error::D1(source)
                            if is_ref_changed_message(&source.cause())
                    );
                if guard_aborted {
                    Err(conflict_failure(
                        "ref_changed",
                        String::from("a ref changed while the push was being applied"),
                    ))
                } else {
                    Err(storage_failure(err))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    use sekai_storage::commit_hash;
    use sekai_util::{Dimension, RegionKind, hash_bytes};
    use sqlx::Row;

    fn hash(byte: u8) -> Hash {
        [byte; 32]
    }

    fn hex(hash: &Hash) -> String {
        hex_hash(*hash)
    }

    fn tagged(tag: &[u8], bytes: &[u8]) -> Hash {
        hash_bytes(&[tag, bytes].concat())
    }

    fn repository() -> Repository {
        Repository {
            id: Uuid::from_u128(1),
            history_id: Uuid::from_u128(2),
        }
    }

    /// Build valid canonical tree node bytes for one chunk blob.
    fn tree_fixture(blob_hash: Hash) -> (Hash, Vec<u8>, Hash, Vec<u8>, Hash, Vec<u8>) {
        let mut region = vec![0, 0];
        region.extend_from_slice(&blob_hash);
        let region_hash = tagged(b"sekai-region-tree-v1\0", &region);

        let mut dim = Vec::new();
        dim.extend_from_slice(&i32::from(RegionKind::Region.raw()).to_be_bytes());
        dim.extend_from_slice(&0i32.to_be_bytes());
        dim.extend_from_slice(&0i32.to_be_bytes());
        dim.extend_from_slice(&region_hash);
        let dim_hash = tagged(b"sekai-dim-tree-v1\0", &dim);

        let mut root = Vec::new();
        root.extend_from_slice(&Dimension::OVERWORLD.raw().to_be_bytes());
        root.extend_from_slice(&dim_hash);
        let root_hash = tagged(b"sekai-root-tree-v1\0", &root);

        (root_hash, root, dim_hash, dim, region_hash, region)
    }

    fn region_node(entries: &[(u8, u8, Hash)]) -> (Hash, Vec<u8>) {
        let mut bytes = Vec::with_capacity(entries.len() * 34);
        for &(cx, cz, blob) in entries {
            bytes.push(cx);
            bytes.push(cz);
            bytes.extend_from_slice(&blob);
        }
        let hash = tagged(b"sekai-region-tree-v1\0", &bytes);
        (hash, bytes)
    }

    fn dim_node(entries: &[(RegionKind, i32, i32, Hash)]) -> (Hash, Vec<u8>) {
        let mut bytes = Vec::with_capacity(entries.len() * 44);
        for &(kind, rx, rz, region) in entries {
            bytes.extend_from_slice(&i32::from(kind.raw()).to_be_bytes());
            bytes.extend_from_slice(&rx.to_be_bytes());
            bytes.extend_from_slice(&rz.to_be_bytes());
            bytes.extend_from_slice(&region);
        }
        let hash = tagged(b"sekai-dim-tree-v1\0", &bytes);
        (hash, bytes)
    }

    fn root_node(entries: &[(i32, Hash)]) -> (Hash, Vec<u8>) {
        let mut bytes = Vec::with_capacity(entries.len() * 36);
        for &(dim, dim_hash) in entries {
            bytes.extend_from_slice(&dim.to_be_bytes());
            bytes.extend_from_slice(&dim_hash);
        }
        let hash = tagged(b"sekai-root-tree-v1\0", &bytes);
        (hash, bytes)
    }

    #[derive(Default)]
    struct MemStore {
        organization: String,
        name: String,
        repository: Option<Repository>,
        refs: Vec<RefEntry>,
        commits: BTreeMap<Hash, CommitRow>,
        parents: BTreeMap<Hash, Vec<Hash>>,
        roots: BTreeMap<Hash, Vec<u8>>,
        dims: BTreeMap<Hash, Vec<u8>>,
        regions: BTreeMap<Hash, Vec<u8>>,
        region_byte_sizes: BTreeMap<Hash, u64>,
        dim_byte_sizes: BTreeMap<Hash, u64>,
        blobs: BTreeMap<Hash, Vec<u8>>,
        commit_requests: RefCell<Vec<BTreeSet<Hash>>>,
        tree_requests: RefCell<Vec<(TreeTable, BTreeSet<Hash>)>>,
        closure_requests: RefCell<Vec<BTreeSet<Hash>>>,
    }

    fn subset_map(
        source: &BTreeMap<Hash, Vec<u8>>,
        hashes: &BTreeSet<Hash>,
    ) -> BTreeMap<Hash, Vec<u8>> {
        hashes
            .iter()
            .filter_map(|hash| source.get(hash).map(|value| (*hash, value.clone())))
            .collect()
    }

    #[allow(clippy::unused_async_trait_impl)]
    impl FetchStore for MemStore {
        async fn repository(
            &self,
            organization: &str,
            name: &str,
        ) -> std::result::Result<Option<Repository>, Failure> {
            Ok((organization == self.organization && name == self.name)
                .then(|| self.repository.clone())
                .flatten())
        }

        async fn refs(
            &self,
            _repository: &Repository,
        ) -> std::result::Result<Vec<RefEntry>, Failure> {
            Ok(self.refs.clone())
        }

        async fn commits(
            &self,
            _history_id: &Uuid,
            hashes: &BTreeSet<Hash>,
        ) -> std::result::Result<BTreeMap<Hash, CommitRow>, Failure> {
            self.commit_requests.borrow_mut().push(hashes.clone());
            Ok(hashes
                .iter()
                .filter_map(|hash| self.commits.get(hash).map(|row| (*hash, row.clone())))
                .collect())
        }

        async fn parents(
            &self,
            _history_id: &Uuid,
            hashes: &BTreeSet<Hash>,
        ) -> std::result::Result<BTreeMap<Hash, Vec<Hash>>, Failure> {
            Ok(hashes
                .iter()
                .filter_map(|hash| self.parents.get(hash).map(|list| (*hash, list.clone())))
                .collect())
        }

        async fn closure(
            &self,
            _history_id: &Uuid,
            roots: &BTreeSet<Hash>,
            limit_failure: fn() -> Failure,
        ) -> std::result::Result<BTreeSet<Hash>, Failure> {
            self.closure_requests.borrow_mut().push(roots.clone());
            let mut seen = BTreeSet::new();
            let mut pending: Vec<Hash> = roots.iter().copied().collect();
            while let Some(hash) = pending.pop() {
                if !seen.insert(hash) {
                    continue;
                }
                if seen.len() > MAX_CLOSURE_COMMITS {
                    return Err(limit_failure());
                }
                if let Some(parents) = self.parents.get(&hash) {
                    pending.extend(parents.iter().copied());
                }
            }
            Ok(seen)
        }

        async fn tree_node_sizes(
            &self,
            _history_id: &Uuid,
            table: TreeTable,
            hashes: &BTreeSet<Hash>,
        ) -> std::result::Result<BTreeMap<Hash, usize>, Failure> {
            let source = match table {
                TreeTable::Root => &self.roots,
                TreeTable::Dim => &self.dims,
                TreeTable::Region => &self.regions,
            };
            Ok(hashes
                .iter()
                .filter_map(|hash| source.get(hash).map(|node| (*hash, node.len())))
                .collect())
        }

        async fn tree_nodes(
            &self,
            _history_id: &Uuid,
            table: TreeTable,
            hashes: &BTreeSet<Hash>,
        ) -> std::result::Result<BTreeMap<Hash, Vec<u8>>, Failure> {
            self.tree_requests
                .borrow_mut()
                .push((table, hashes.clone()));
            let source = match table {
                TreeTable::Root => &self.roots,
                TreeTable::Dim => &self.dims,
                TreeTable::Region => &self.regions,
            };
            Ok(subset_map(source, hashes))
        }

        async fn blob_sizes(
            &self,
            _history_id: &Uuid,
            hashes: &BTreeSet<Hash>,
        ) -> std::result::Result<BTreeMap<Hash, usize>, Failure> {
            Ok(hashes
                .iter()
                .filter_map(|hash| self.blobs.get(hash).map(|payload| (*hash, payload.len())))
                .collect())
        }

        async fn blobs(
            &self,
            _history_id: &Uuid,
            hashes: &BTreeSet<Hash>,
        ) -> std::result::Result<BTreeMap<Hash, Vec<u8>>, Failure> {
            Ok(subset_map(&self.blobs, hashes))
        }
    }

    #[allow(clippy::unused_async_trait_impl)]
    impl PushStore for MemStore {
        async fn blobs_exist(
            &self,
            _history_id: &Uuid,
            hashes: &BTreeSet<Hash>,
        ) -> std::result::Result<BTreeSet<Hash>, Failure> {
            Ok(hashes
                .iter()
                .copied()
                .filter(|hash| self.blobs.contains_key(hash))
                .collect())
        }

        async fn region_sizes(
            &self,
            _history_id: &Uuid,
            hashes: &BTreeSet<Hash>,
        ) -> std::result::Result<BTreeMap<Hash, u64>, Failure> {
            Ok(hashes
                .iter()
                .filter_map(|hash| self.region_byte_sizes.get(hash).map(|size| (*hash, *size)))
                .collect())
        }

        async fn apply_push(
            &mut self,
            _repository: &Repository,
            writes: &PushWrites,
        ) -> std::result::Result<(), Failure> {
            for (hash, payload) in &writes.blobs {
                self.blobs.entry(*hash).or_insert_with(|| payload.clone());
            }
            for (hash, node) in &writes.regions {
                self.regions.entry(*hash).or_insert_with(|| node.clone());
            }
            for (hash, size) in &writes.region_sizes {
                self.region_byte_sizes.entry(*hash).or_insert(*size);
            }
            for (hash, node) in &writes.dims {
                self.dims.entry(*hash).or_insert_with(|| node.clone());
            }
            for (hash, size) in &writes.dim_sizes {
                self.dim_byte_sizes.entry(*hash).or_insert(*size);
            }
            for (hash, node) in &writes.roots {
                self.roots.entry(*hash).or_insert_with(|| node.clone());
            }
            for (hash, commit, parents) in &writes.commits {
                self.commits.entry(*hash).or_insert(CommitRow {
                    created_at_ms: commit.created_at_ms,
                    root: *commit.root.as_bytes(),
                });
                self.parents.insert(*hash, parents.clone());
            }
            for command in &writes.commands {
                let full = command.name.full_name();
                match command.new {
                    None => self.refs.retain(|entry| entry.name != full),
                    Some(commit) => {
                        if let Some(entry) = self.refs.iter_mut().find(|entry| entry.name == full) {
                            entry.commit = commit;
                        } else {
                            self.refs.push(RefEntry {
                                name: full,
                                commit,
                                created_at_ms: 1,
                            });
                        }
                    }
                }
            }
            Ok(())
        }
    }

    fn decode_stream(bytes: &[u8]) -> Vec<ObjectRecord> {
        let mut records = Vec::new();
        let mut remaining = bytes;
        while !remaining.is_empty() {
            let (record, rest) = postcard::take_from_bytes::<ObjectRecord>(remaining).unwrap();
            records.push(record);
            remaining = rest;
        }
        records
    }

    fn record_kind(record: &ObjectRecord) -> &'static str {
        match record {
            ObjectRecord::Commands(_) => "commands",
            ObjectRecord::Blob { .. } => "blob",
            ObjectRecord::Root { .. } => "root",
            ObjectRecord::Dim { .. } => "dim",
            ObjectRecord::Region { .. } => "region",
            ObjectRecord::Commit(_) => "commit",
        }
    }

    fn record_hash(record: &ObjectRecord) -> Option<Hash> {
        match record {
            ObjectRecord::Blob { hash, .. } => Some(*hash.as_bytes()),
            ObjectRecord::Root { hash, .. } => Some(*hash.as_bytes()),
            ObjectRecord::Dim { hash, .. } => Some(*hash.as_bytes()),
            ObjectRecord::Region { hash, .. } => Some(*hash.as_bytes()),
            ObjectRecord::Commit(commit) => Some(commit.id.0),
            ObjectRecord::Commands(_) => None,
        }
    }

    fn record_payload(record: &ObjectRecord) -> Option<&[u8]> {
        match record {
            ObjectRecord::Blob { payload, .. }
            | ObjectRecord::Root { payload, .. }
            | ObjectRecord::Dim { payload, .. }
            | ObjectRecord::Region { payload, .. } => Some(payload),
            ObjectRecord::Commands(_) | ObjectRecord::Commit(_) => None,
        }
    }

    fn fixture_store() -> (MemStore, Hash, Hash) {
        let blob_hash = hash(0xaa);
        let payload = b"captured chunk payload".to_vec();
        let (root_hash, root, dim_hash, dim, region_hash, region) = tree_fixture(blob_hash);
        let parents: Vec<Hash> = Vec::new();
        let created_at_ms = 1_700_000_000_000;
        let commit = commit_hash(&[], created_at_ms, RootHash::new(root_hash)).0;
        let mut store = MemStore {
            organization: "my-org".to_owned(),
            name: "my-repo".to_owned(),
            repository: Some(repository()),
            ..MemStore::default()
        };
        store.refs.push(RefEntry {
            name: ACTIVE_FULL_REF.to_owned(),
            commit,
            created_at_ms: 1,
        });
        store.commits.insert(
            commit,
            CommitRow {
                created_at_ms,
                root: root_hash,
            },
        );
        store.parents.insert(commit, parents);
        store.roots.insert(root_hash, root);
        store.dims.insert(dim_hash, dim);
        store.regions.insert(region_hash, region);
        let size = u64::try_from(payload.len()).unwrap();
        store.region_byte_sizes.insert(region_hash, size);
        store.dim_byte_sizes.insert(dim_hash, size);
        store.blobs.insert(blob_hash, payload);
        (store, commit, root_hash)
    }

    #[test]
    fn parses_only_lowercase_64_hex_hashes() {
        let value = hex(&hash(0xab));
        let parsed = parse_hash(&value).unwrap();
        assert_eq!(parsed, hash(0xab));
        assert!(parse_hash(&value.to_uppercase()).is_none());
        assert!(parse_hash(&value[..63]).is_none());
        assert!(parse_hash(&format!("{value}0")).is_none());
        assert!(parse_hash(&"g".repeat(64)).is_none());
    }

    #[test]
    fn fetch_request_reports_invalid_and_oversized_hash_lists() {
        let request = FetchRequest {
            want: vec!["not-a-hash".to_owned()],
            have: Vec::new(),
        };
        let failure = parse_fetch(&request).err().unwrap();
        assert_eq!(failure.status, 422);
        assert_eq!(failure.error.code, "invalid_hash");
        assert!(failure.error.message.contains("want"));

        let request = FetchRequest {
            want: Vec::new(),
            have: vec![hex(&hash(1)); MAX_LIST_HASHES + 1],
        };
        let failure = parse_fetch(&request).err().unwrap();
        assert_eq!(failure.status, 422);
        assert_eq!(failure.error.code, "invalid_request");
    }

    #[test]
    fn fetch_body_reports_oversized_and_malformed_json() {
        let oversized = vec![b' '; MAX_FETCH_BODY_BYTES + 1];
        let failure = parse_fetch_body(&oversized).err().unwrap();
        assert_eq!(failure.status, 413);
        assert_eq!(failure.error.code, "request_too_large");

        let failure = parse_fetch_body(b"not json").err().unwrap();
        assert_eq!(failure.status, 400);
        assert_eq!(failure.error.code, "bad_request");
    }

    #[tokio::test]
    async fn fetch_body_stream_enforces_the_cap_before_buffering_more() {
        let stream =
            futures_util::stream::iter([Ok(vec![b' '; MAX_FETCH_BODY_BYTES]), Ok(vec![b' '; 1])]);
        let failure = read_body_bounded(stream, MAX_FETCH_BODY_BYTES)
            .await
            .err()
            .unwrap();
        assert_eq!(failure.status, 413);
        assert_eq!(failure.error.code, "request_too_large");

        let stream = futures_util::stream::iter([Ok(vec![b' '; MAX_FETCH_BODY_BYTES])]);
        let bytes = read_body_bounded(stream, MAX_FETCH_BODY_BYTES)
            .await
            .unwrap();
        assert_eq!(bytes.len(), MAX_FETCH_BODY_BYTES);
    }

    #[test]
    fn hash_statements_chunk_hashes_and_bind_the_history_id() {
        let history = Uuid::from_u128(1);
        let hashes: Vec<Hash> = (0..=u8::try_from(QUERY_BATCH).unwrap()).map(hash).collect();
        let statements = hash_statements(&history, &hashes, |count| {
            format!("IN ({})", placeholders(count))
        });
        assert_eq!(statements.len(), 2);
        assert_eq!(statements[0].1.len(), QUERY_BATCH + 1);
        assert_eq!(statements[1].1.len(), 2);
        assert_eq!(statements[0].0.matches('?').count(), QUERY_BATCH);
        assert!(
            hash_statements(&history, &[], |count| format!(
                "IN ({})",
                placeholders(count)
            ))
            .is_empty()
        );
    }

    #[tokio::test]
    async fn advertisement_names_protocol_hash_active_ref_and_refs() {
        let commit = hash(0x11);
        let store = MemStore {
            organization: "my-org".to_owned(),
            name: "my-repo".to_owned(),
            repository: Some(repository()),
            refs: vec![
                RefEntry {
                    name: ACTIVE_FULL_REF.to_owned(),
                    commit,
                    created_at_ms: 1,
                },
                RefEntry {
                    name: "refs/tags/v1".to_owned(),
                    commit: hash(0x22),
                    created_at_ms: 2,
                },
            ],
            ..MemStore::default()
        };
        let advertisement = advertisement(&store, "my-org", "my-repo").await.unwrap();
        assert_eq!(advertisement.protocol, PROTOCOL_VERSION);
        assert_eq!(advertisement.repository, "my-org/my-repo");
        assert_eq!(advertisement.schema_version, STORE_VERSION);
        assert_eq!(advertisement.hash, "blake3-256");
        assert_eq!(advertisement.active, "main");
        assert_eq!(advertisement.refs.len(), 2);
        assert!(advertisement.refs[0].active);
        assert!(!advertisement.refs[1].active);
        assert_eq!(advertisement.refs[0].commit, hex(&commit));
    }

    #[tokio::test]
    async fn advertises_an_unknown_repository_as_not_found() {
        let store = MemStore {
            organization: "other".to_owned(),
            name: "repo".to_owned(),
            ..MemStore::default()
        };
        let failure = advertisement(&store, "my-org", "my-repo")
            .await
            .err()
            .unwrap();
        assert_eq!(failure.status, 404);
        assert_eq!(failure.error.code, "repository_not_found");
    }

    #[tokio::test]
    async fn fetches_the_complete_closure_of_a_wanted_commit() {
        let (store, commit, root_hash) = fixture_store();
        let request = FetchRequest {
            want: vec![hex(&commit)],
            have: Vec::new(),
        };
        let bytes = fetch_stream(&store, "my-org", "my-repo", &request)
            .await
            .unwrap();
        let records = decode_stream(&bytes);
        let kinds: Vec<&str> = records.iter().map(record_kind).collect();
        assert_eq!(kinds, ["commit", "root", "dim", "region", "blob"]);
        match &records[0] {
            ObjectRecord::Commit(record) => {
                assert_eq!(record.id, CommitId(commit));
                assert_eq!(record.root, RootHash::new(root_hash));
                assert_eq!(record.parents, Vec::new());
            }
            other => panic!("expected a commit record, got {other:?}"),
        }
        assert_eq!(record_hash(&records[1]), Some(root_hash));
        assert_eq!(record_hash(&records[4]), Some(hash(0xaa)));
        assert_eq!(
            record_payload(&records[4]),
            Some(b"captured chunk payload".as_slice())
        );
    }

    #[tokio::test]
    async fn subtracts_commits_and_shared_trees_already_in_have() {
        let (mut store, base_commit, root_hash) = fixture_store();
        let child_created = 1_700_000_000_001;
        let child = commit_hash(
            &[CommitId(base_commit)],
            child_created,
            RootHash::new(root_hash),
        )
        .0;
        store.commits.insert(
            child,
            CommitRow {
                created_at_ms: child_created,
                root: root_hash,
            },
        );
        store.parents.insert(child, vec![base_commit]);
        store.refs.push(RefEntry {
            name: "refs/heads/feature".to_owned(),
            commit: child,
            created_at_ms: 2,
        });

        let request = FetchRequest {
            want: vec![hex(&child)],
            have: vec![hex(&base_commit)],
        };
        let bytes = fetch_stream(&store, "my-org", "my-repo", &request)
            .await
            .unwrap();
        let records = decode_stream(&bytes);
        assert_eq!(records.len(), 1);
        assert_eq!(record_kind(&records[0]), "commit");
        assert_eq!(record_hash(&records[0]), Some(child));
    }

    #[tokio::test]
    async fn omits_a_shared_blob_when_the_tree_node_is_new() {
        let (mut store, _base_commit, _root_hash) = fixture_store();
        let shared_blob = hash(0xaa);
        let second_blob = hash(0xbb);
        store.blobs.insert(second_blob, b"other chunk".to_vec());

        // A second region node shares blob 0xaa and adds blob 0xbb; the new
        // commit is the only reachable commit.
        let mut region = vec![0u8, 0];
        region.extend_from_slice(&second_blob);
        region.extend_from_slice(&[1u8, 1]);
        region.extend_from_slice(&shared_blob);
        let region_hash = tagged(b"sekai-region-tree-v1\0", &region);
        let mut dim = Vec::new();
        dim.extend_from_slice(&0i32.to_be_bytes());
        dim.extend_from_slice(&0i32.to_be_bytes());
        dim.extend_from_slice(&0i32.to_be_bytes());
        dim.extend_from_slice(&region_hash);
        let dim_hash = tagged(b"sekai-dim-tree-v1\0", &dim);
        let mut root = Vec::new();
        root.extend_from_slice(&Dimension::OVERWORLD.raw().to_be_bytes());
        root.extend_from_slice(&dim_hash);
        let root_hash = tagged(b"sekai-root-tree-v1\0", &root);

        let (have_root, _, _, _, _, _) = tree_fixture(hash(0xaa));
        let have_commit = CommitRow {
            created_at_ms: 1,
            root: have_root,
        };
        let old_hash = commit_hash(&[], 1, RootHash::new(have_root)).0;
        store.commits.insert(old_hash, have_commit);
        store.refs = vec![RefEntry {
            name: ACTIVE_FULL_REF.to_owned(),
            commit: old_hash,
            created_at_ms: 1,
        }];
        store.regions.insert(region_hash, region);
        store.dims.insert(dim_hash, dim);
        store.roots.insert(root_hash, root);
        let new_commit = commit_hash(&[CommitId(old_hash)], 2, RootHash::new(root_hash)).0;
        store.commits.insert(
            new_commit,
            CommitRow {
                created_at_ms: 2,
                root: root_hash,
            },
        );
        store.parents.insert(new_commit, vec![old_hash]);
        store.refs.push(RefEntry {
            name: "refs/heads/feature".to_owned(),
            commit: new_commit,
            created_at_ms: 2,
        });

        let request = FetchRequest {
            want: vec![hex(&new_commit)],
            have: vec![hex(&old_hash)],
        };
        let bytes = fetch_stream(&store, "my-org", "my-repo", &request)
            .await
            .unwrap();
        let records = decode_stream(&bytes);
        let blob_hashes: Vec<Hash> = records
            .iter()
            .filter(|record| record_kind(record) == "blob")
            .filter_map(record_hash)
            .collect();
        assert_eq!(blob_hashes, [second_blob]);
        assert!(
            !records
                .iter()
                .any(|record| record_hash(record) == Some(shared_blob))
        );
        for kind in ["commit", "root", "dim", "region"] {
            assert!(records.iter().any(|record| record_kind(record) == kind));
        }
    }

    #[tokio::test]
    async fn incremental_fetch_indexes_only_have_seed_trees_not_full_history() {
        let blob_hash = hash(0xaa);
        let payload = b"captured chunk payload".to_vec();
        let (root_hash, root, dim_hash, dim, region_hash, region) = tree_fixture(blob_hash);
        let mut store = MemStore {
            organization: "my-org".to_owned(),
            name: "my-repo".to_owned(),
            repository: Some(repository()),
            ..MemStore::default()
        };

        let mut previous: Option<Hash> = None;
        for index in 0..80u64 {
            let parents: Vec<CommitId> = previous.into_iter().map(CommitId).collect();
            let (old_root, old_node) = root_node(&[(i32::try_from(index).unwrap(), hash(0x55))]);
            let commit = commit_hash(&parents, index + 1, RootHash::new(old_root)).0;
            store.commits.insert(
                commit,
                CommitRow {
                    created_at_ms: index + 1,
                    root: old_root,
                },
            );
            store
                .parents
                .insert(commit, parents.iter().map(|parent| parent.0).collect());
            store.roots.insert(old_root, old_node);
            previous = Some(commit);
        }
        let tip = previous.unwrap();
        let tip_parents = vec![CommitId(tip)];
        let tip_commit = commit_hash(&tip_parents, 1_000, RootHash::new(root_hash)).0;
        store.commits.insert(
            tip_commit,
            CommitRow {
                created_at_ms: 1_000,
                root: root_hash,
            },
        );
        store.parents.insert(tip_commit, vec![tip]);

        let wanted = commit_hash(&[CommitId(tip_commit)], 1_001, RootHash::new(root_hash)).0;
        store.commits.insert(
            wanted,
            CommitRow {
                created_at_ms: 1_001,
                root: root_hash,
            },
        );
        store.parents.insert(wanted, vec![tip_commit]);
        store.refs.push(RefEntry {
            name: ACTIVE_FULL_REF.to_owned(),
            commit: wanted,
            created_at_ms: 1,
        });
        store.roots.insert(root_hash, root);
        store.dims.insert(dim_hash, dim);
        store.regions.insert(region_hash, region);
        let size = u64::try_from(payload.len()).unwrap();
        store.region_byte_sizes.insert(region_hash, size);
        store.dim_byte_sizes.insert(dim_hash, size);
        store.blobs.insert(blob_hash, payload);

        let request = FetchRequest {
            want: vec![hex(&wanted)],
            have: vec![hex(&tip_commit)],
        };
        let bytes = fetch_stream(&store, "my-org", "my-repo", &request)
            .await
            .unwrap();
        let records = decode_stream(&bytes);
        assert_eq!(records.len(), 1);
        assert_eq!(record_hash(&records[0]), Some(wanted));

        let requested_commits: BTreeSet<Hash> = store
            .commit_requests
            .borrow()
            .iter()
            .flatten()
            .copied()
            .collect();
        assert_eq!(
            requested_commits,
            BTreeSet::from([tip_commit, wanted]),
            "an incremental fetch must not load every commit in the have closure"
        );
        let tree_requests = store.tree_requests.borrow();
        let requested_roots: BTreeSet<Hash> = tree_requests
            .iter()
            .filter(|(table, _)| *table == TreeTable::Root)
            .flat_map(|(_, hashes)| hashes.iter().copied())
            .collect();
        assert_eq!(requested_roots, BTreeSet::from([root_hash]));
        assert!(
            !tree_requests
                .iter()
                .any(|(table, _)| *table == TreeTable::Region),
            "an unchanged root must not walk have region nodes"
        );
    }

    #[tokio::test]
    async fn changed_region_only_compares_the_matching_have_region() {
        let blob_a = hash(0xa1);
        let blob_b = hash(0xb2);
        let blob_c = hash(0xc3);
        let (region_a_old, region_a_old_node) = region_node(&[(0, 0, blob_a)]);
        let (region_b, region_b_node) = region_node(&[(0, 0, blob_b)]);
        let (region_a_new, region_a_new_node) = region_node(&[(0, 0, blob_a), (1, 0, blob_c)]);
        let (dim_old, dim_old_node) = dim_node(&[
            (RegionKind::Region, 0, 0, region_a_old),
            (RegionKind::Region, 1, 0, region_b),
        ]);
        let (dim_new, dim_new_node) = dim_node(&[
            (RegionKind::Region, 0, 0, region_a_new),
            (RegionKind::Region, 1, 0, region_b),
        ]);
        let (root_old, root_old_node) = root_node(&[(Dimension::OVERWORLD.raw(), dim_old)]);
        let (root_new, root_new_node) = root_node(&[(Dimension::OVERWORLD.raw(), dim_new)]);
        let created = 1_700_000_000_000u64;
        let old_commit = commit_hash(&[], created, RootHash::new(root_old)).0;
        let new_commit = commit_hash(
            &[CommitId(old_commit)],
            created + 1,
            RootHash::new(root_new),
        )
        .0;

        let mut store = MemStore {
            organization: "my-org".to_owned(),
            name: "my-repo".to_owned(),
            repository: Some(repository()),
            ..MemStore::default()
        };
        store.refs.push(RefEntry {
            name: ACTIVE_FULL_REF.to_owned(),
            commit: new_commit,
            created_at_ms: 1,
        });
        store.commits.insert(
            old_commit,
            CommitRow {
                created_at_ms: created,
                root: root_old,
            },
        );
        store.commits.insert(
            new_commit,
            CommitRow {
                created_at_ms: created + 1,
                root: root_new,
            },
        );
        store.parents.insert(old_commit, Vec::new());
        store.parents.insert(new_commit, vec![old_commit]);
        store.roots.insert(root_old, root_old_node);
        store.roots.insert(root_new, root_new_node);
        store.dims.insert(dim_old, dim_old_node);
        store.dims.insert(dim_new, dim_new_node);
        store.regions.insert(region_a_old, region_a_old_node);
        store.regions.insert(region_b, region_b_node);
        store.regions.insert(region_a_new, region_a_new_node);
        store.blobs.insert(blob_a, b"shared".to_vec());
        store.blobs.insert(blob_b, b"unchanged".to_vec());
        store.blobs.insert(blob_c, b"new".to_vec());

        let request = FetchRequest {
            want: vec![hex(&new_commit)],
            have: vec![hex(&old_commit)],
        };
        let bytes = fetch_stream(&store, "my-org", "my-repo", &request)
            .await
            .unwrap();
        let records = decode_stream(&bytes);
        let kinds: Vec<&str> = records.iter().map(record_kind).collect();
        assert_eq!(kinds, ["commit", "root", "dim", "region", "blob"]);
        assert_eq!(record_hash(&records[3]), Some(region_a_new));
        assert_eq!(record_hash(&records[4]), Some(blob_c));

        let requested_regions: BTreeSet<Hash> = store
            .tree_requests
            .borrow()
            .iter()
            .filter(|(table, _)| *table == TreeTable::Region)
            .flat_map(|(_, hashes)| hashes.iter().copied())
            .collect();
        assert_eq!(
            requested_regions,
            BTreeSet::from([region_a_old, region_a_new]),
            "unchanged have region nodes must not be loaded"
        );
    }

    #[test]
    fn blob_batches_respect_the_payload_budget_and_size_cap() {
        let mut sizes = BTreeMap::new();
        for index in 0..100u8 {
            sizes.insert(hash(index), 1_024);
        }
        let batches = blob_batches(&sizes).unwrap();
        assert_eq!(batches.iter().map(BTreeSet::len).collect::<Vec<_>>(), [100]);

        let mut sizes = BTreeMap::new();
        for index in 0..5u8 {
            sizes.insert(hash(index), 2_000_000);
        }
        let batches = blob_batches(&sizes).unwrap();
        assert_eq!(
            batches.iter().map(BTreeSet::len).collect::<Vec<_>>(),
            [4, 1]
        );
        let batches = node_batches(&sizes).unwrap();
        assert_eq!(
            batches.iter().map(BTreeSet::len).collect::<Vec<_>>(),
            [2, 2, 1]
        );

        let mut oversized = BTreeMap::new();
        oversized.insert(hash(0xff), usize::try_from(MAX_OBJECT_LEN).unwrap() + 1);
        let failure = blob_batches(&oversized).err().unwrap();
        assert_eq!(failure.status, 413);
        assert_eq!(failure.error.code, "response_too_large");
    }

    #[tokio::test]
    async fn refuses_wants_not_reachable_from_this_repository_refs() {
        let (mut store, _commit, root_hash) = fixture_store();
        let unreachable = commit_hash(&[], 1, RootHash::new(root_hash)).0;
        store.commits.insert(
            unreachable,
            CommitRow {
                created_at_ms: 1,
                root: root_hash,
            },
        );
        let request = FetchRequest {
            want: vec![hex(&unreachable)],
            have: Vec::new(),
        };
        let failure = fetch_stream(&store, "my-org", "my-repo", &request)
            .await
            .err()
            .unwrap();
        assert_eq!(failure.status, 404);
        assert_eq!(failure.error.code, "commit_not_found");
    }

    #[tokio::test]
    async fn ignores_haves_outside_the_repository_ref_closure() {
        let (mut store, base_commit, root_hash) = fixture_store();
        let private_created = 1_700_000_000_009;
        let private = commit_hash(
            &[CommitId(base_commit)],
            private_created,
            RootHash::new(root_hash),
        )
        .0;
        store.commits.insert(
            private,
            CommitRow {
                created_at_ms: private_created,
                root: root_hash,
            },
        );
        store.parents.insert(private, vec![base_commit]);

        let request = FetchRequest {
            want: vec![hex(&base_commit)],
            have: vec![hex(&private)],
        };
        let bytes = fetch_stream(&store, "my-org", "my-repo", &request)
            .await
            .unwrap();
        let records = decode_stream(&bytes);
        assert!(
            records
                .iter()
                .any(|record| record_hash(record) == Some(base_commit))
        );
        assert_eq!(records.len(), 5);
    }

    #[tokio::test]
    async fn accepts_reachable_haves_outside_the_wanted_closure() {
        let (mut store, base_commit, root_hash) = fixture_store();
        let created = 1_700_000_000_000;
        let old_tracking = commit_hash(
            &[CommitId(base_commit)],
            created + 1,
            RootHash::new(root_hash),
        )
        .0;
        let main_tip = commit_hash(
            &[CommitId(old_tracking)],
            created + 2,
            RootHash::new(root_hash),
        )
        .0;
        let wanted = commit_hash(
            &[CommitId(base_commit)],
            created + 3,
            RootHash::new(root_hash),
        )
        .0;
        for (commit, created_at, parent) in [
            (old_tracking, created + 1, base_commit),
            (main_tip, created + 2, old_tracking),
            (wanted, created + 3, base_commit),
        ] {
            store.commits.insert(
                commit,
                CommitRow {
                    created_at_ms: created_at,
                    root: root_hash,
                },
            );
            store.parents.insert(commit, vec![parent]);
        }
        store.refs = vec![
            RefEntry {
                name: ACTIVE_FULL_REF.to_owned(),
                commit: main_tip,
                created_at_ms: 1,
            },
            RefEntry {
                name: "refs/heads/feature".to_owned(),
                commit: wanted,
                created_at_ms: 2,
            },
        ];

        let request = FetchRequest {
            want: vec![hex(&wanted)],
            have: vec![hex(&old_tracking)],
        };
        let bytes = fetch_stream(&store, "my-org", "my-repo", &request)
            .await
            .unwrap();
        let records = decode_stream(&bytes);
        assert_eq!(records.len(), 1);
        assert_eq!(record_hash(&records[0]), Some(wanted));
    }

    #[tokio::test]
    async fn ignores_unproven_haves_without_walking_all_ref_tips() {
        let (mut store, base_commit, root_hash) = fixture_store();
        let other_created = 1_700_000_000_010;
        let other_tip = commit_hash(&[], other_created, RootHash::new(root_hash)).0;
        store.commits.insert(
            other_tip,
            CommitRow {
                created_at_ms: other_created,
                root: root_hash,
            },
        );
        store.refs.push(RefEntry {
            name: "refs/heads/other".to_owned(),
            commit: other_tip,
            created_at_ms: 2,
        });
        let stale = commit_hash(
            &[CommitId(base_commit)],
            1_700_000_000_011,
            RootHash::new(root_hash),
        )
        .0;

        let request = FetchRequest {
            want: vec![hex(&base_commit)],
            have: vec![hex(&stale)],
        };
        let bytes = fetch_stream(&store, "my-org", "my-repo", &request)
            .await
            .unwrap();
        let records = decode_stream(&bytes);
        assert_eq!(records.len(), 5);

        let nonempty: Vec<BTreeSet<Hash>> = store
            .closure_requests
            .borrow()
            .iter()
            .filter(|roots| !roots.is_empty())
            .cloned()
            .collect();
        assert_eq!(
            nonempty,
            vec![BTreeSet::from([base_commit])],
            "an unproven have must not trigger a walk over all ref tips"
        );
    }

    #[tokio::test]
    async fn missing_objects_fail_as_storage_errors() {
        let (mut store, commit, _root_hash) = fixture_store();
        store.blobs.clear();
        let request = FetchRequest {
            want: vec![hex(&commit)],
            have: Vec::new(),
        };
        let failure = fetch_stream(&store, "my-org", "my-repo", &request)
            .await
            .err()
            .unwrap();
        assert_eq!(failure.status, 500);
        assert_eq!(failure.error.code, "storage_error");
    }

    fn push_body(commands: &serde_json::Value, objects: &[ObjectRecord]) -> Vec<u8> {
        let commands_json =
            serde_json::to_string(&serde_json::json!({ "commands": commands })).unwrap();
        let mut body = Vec::new();
        write_record(&mut body, &ObjectRecord::Commands(commands_json)).unwrap();
        for record in objects {
            write_record(&mut body, record).unwrap();
        }
        body
    }

    fn push_commit(commit: Hash, created_at_ms: u64, parents: &[Hash], root: Hash) -> ObjectRecord {
        ObjectRecord::Commit(CommitRecord {
            id: CommitId(commit),
            created_at_ms,
            parents: parents.iter().copied().map(CommitId).collect(),
            root: RootHash::new(root),
        })
    }

    fn empty_store() -> MemStore {
        MemStore {
            organization: "my-org".to_owned(),
            name: "my-repo".to_owned(),
            repository: Some(repository()),
            ..MemStore::default()
        }
    }

    fn valid_blob_fixture() -> (Hash, Vec<u8>) {
        let nbt = [10u8, 0, 0, 0];
        let mut payload = vec![3u8];
        payload.extend_from_slice(&nbt);
        (hash_bytes(&nbt), payload)
    }

    fn valid_blob_from_nbt(nbt: &[u8]) -> (Hash, Vec<u8>) {
        let mut payload = vec![3u8];
        payload.extend_from_slice(nbt);
        (hash_bytes(nbt), payload)
    }

    #[tokio::test]
    async fn push_caches_dimension_sizes_from_new_and_stored_objects() {
        let (blob_a, payload_a) = valid_blob_from_nbt(&[10, 0, 0, 0]);
        let (blob_b, payload_b) = valid_blob_from_nbt(&[10, 0, 0, 1, 0, 1, b'a', 42, 0]);
        let (region_a, region_a_node) = region_node(&[(0, 0, blob_a)]);
        let (over_dim, over_dim_node) = dim_node(&[(RegionKind::Region, 0, 0, region_a)]);
        let (nether_dim, nether_dim_node) = dim_node(&[(RegionKind::Poi, 0, 0, region_a)]);
        let (root, root_node_bytes) = root_node(&[
            (Dimension::OVERWORLD.raw(), over_dim),
            (Dimension::NETHER.raw(), nether_dim),
        ]);
        let created_at_ms = 1_700_000_000_000u64;
        let commit = commit_hash(&[], created_at_ms, RootHash::new(root)).0;
        let commands = serde_json::json!([{
            "ref": "refs/heads/main",
            "old": null,
            "new": hex(&commit),
            "force": false,
        }]);
        let body = push_body(
            &commands,
            &[
                ObjectRecord::Blob {
                    hash: ChunkHash::new(blob_a),
                    payload: payload_a.clone(),
                },
                ObjectRecord::Blob {
                    hash: ChunkHash::new(blob_b),
                    payload: payload_b.clone(),
                },
                ObjectRecord::Region {
                    hash: RegionHash::new(region_a),
                    payload: region_a_node,
                },
                ObjectRecord::Dim {
                    hash: DimHash::new(over_dim),
                    payload: over_dim_node,
                },
                ObjectRecord::Dim {
                    hash: DimHash::new(nether_dim),
                    payload: nether_dim_node,
                },
                ObjectRecord::Root {
                    hash: RootHash::new(root),
                    payload: root_node_bytes,
                },
                push_commit(commit, created_at_ms, &[], root),
            ],
        );
        let parsed = parse_push_body(&body).unwrap();
        let mut store = empty_store();
        push_stream(&mut store, "my-org", "my-repo", parsed)
            .await
            .unwrap();
        let bytes_a = u64::try_from(payload_a.len()).unwrap();
        let bytes_b = u64::try_from(payload_b.len()).unwrap();
        assert_eq!(store.region_byte_sizes.get(&region_a), Some(&bytes_a));
        assert_eq!(store.dim_byte_sizes.get(&over_dim), Some(&bytes_a));
        assert_eq!(store.dim_byte_sizes.get(&nether_dim), Some(&bytes_a));

        // An incremental push adds one changed region; the new dimension node
        // sums it with the stored region size without reloading the old node.
        let (region_new, region_new_node) = region_node(&[(2, 2, blob_b), (3, 3, blob_a)]);
        let (over_new, over_new_node) = dim_node(&[
            (RegionKind::Region, 0, 0, region_a),
            (RegionKind::Region, 1, 1, region_new),
        ]);
        let (root_new, root_new_node) = root_node(&[
            (Dimension::OVERWORLD.raw(), over_new),
            (Dimension::NETHER.raw(), nether_dim),
        ]);
        let child_time = created_at_ms + 1;
        let child = commit_hash(&[CommitId(commit)], child_time, RootHash::new(root_new)).0;
        let commands = serde_json::json!([{
            "ref": "refs/heads/main",
            "old": hex(&commit),
            "new": hex(&child),
            "force": false,
        }]);
        let body = push_body(
            &commands,
            &[
                ObjectRecord::Region {
                    hash: RegionHash::new(region_new),
                    payload: region_new_node,
                },
                ObjectRecord::Dim {
                    hash: DimHash::new(over_new),
                    payload: over_new_node,
                },
                ObjectRecord::Root {
                    hash: RootHash::new(root_new),
                    payload: root_new_node,
                },
                push_commit(child, child_time, &[commit], root_new),
            ],
        );
        let parsed = parse_push_body(&body).unwrap();
        push_stream(&mut store, "my-org", "my-repo", parsed)
            .await
            .unwrap();
        let new_region_bytes = bytes_a + bytes_b;
        assert_eq!(
            store.region_byte_sizes.get(&region_new),
            Some(&new_region_bytes)
        );
        assert_eq!(
            store.dim_byte_sizes.get(&over_new),
            Some(&(bytes_a + new_region_bytes))
        );
        assert!(
            !store
                .tree_requests
                .borrow()
                .iter()
                .any(|(table, _)| *table == TreeTable::Root || *table == TreeTable::Dim),
            "incremental sizing must reuse cached region sizes"
        );
    }

    #[tokio::test]
    async fn push_does_not_persist_legacy_region_sizes() {
        let (blob, payload) = valid_blob_from_nbt(&[10, 0, 0, 0]);
        let blob_len = u64::try_from(payload.len()).unwrap();
        let mut store = empty_store();
        store.blobs.insert(blob, payload);
        let legacy_count = MAX_PUSH_STATEMENTS;
        let mut dim_entries = Vec::with_capacity(legacy_count);
        for index in 0..legacy_count {
            let cx = u8::try_from(index % 32).unwrap();
            let cz = u8::try_from(index / 32).unwrap();
            let (region, region_node) = region_node(&[(cx, cz, blob)]);
            store.regions.insert(region, region_node);
            dim_entries.push((RegionKind::Region, i32::try_from(index).unwrap(), 0, region));
        }
        let (dim, dim_node) = dim_node(&dim_entries);
        let (root, root_node) = root_node(&[(Dimension::OVERWORLD.raw(), dim)]);
        let created_at_ms = 1_700_000_000_000u64;
        let commit = commit_hash(&[], created_at_ms, RootHash::new(root)).0;
        let commands = serde_json::json!([{
            "ref": "refs/heads/main",
            "old": null,
            "new": hex(&commit),
            "force": false,
        }]);
        let body = push_body(
            &commands,
            &[
                ObjectRecord::Dim {
                    hash: DimHash::new(dim),
                    payload: dim_node,
                },
                ObjectRecord::Root {
                    hash: RootHash::new(root),
                    payload: root_node,
                },
                push_commit(commit, created_at_ms, &[], root),
            ],
        );
        let parsed = parse_push_body(&body).unwrap();
        push_stream(&mut store, "my-org", "my-repo", parsed)
            .await
            .unwrap();
        assert!(store.region_byte_sizes.is_empty());
        assert_eq!(
            store.dim_byte_sizes.get(&dim),
            Some(&(u64::try_from(legacy_count).unwrap() * blob_len))
        );
    }

    #[tokio::test]
    async fn push_verifies_objects_and_applies_commands() {
        let (blob_hash, blob_payload) = valid_blob_fixture();
        let (root_hash, root, dim_hash, dim, region_hash, region) = tree_fixture(blob_hash);
        let created_at_ms = 1_700_000_000_000u64;
        let commit = commit_hash(&[], created_at_ms, RootHash::new(root_hash)).0;

        let commands = serde_json::json!([{
            "ref": "refs/heads/main",
            "old": null,
            "new": hex(&commit),
            "force": false,
        }]);
        let body = push_body(
            &commands,
            &[
                ObjectRecord::Blob {
                    hash: ChunkHash::new(blob_hash),
                    payload: blob_payload.clone(),
                },
                ObjectRecord::Region {
                    hash: RegionHash::new(region_hash),
                    payload: region,
                },
                ObjectRecord::Dim {
                    hash: DimHash::new(dim_hash),
                    payload: dim,
                },
                ObjectRecord::Root {
                    hash: RootHash::new(root_hash),
                    payload: root,
                },
                push_commit(commit, created_at_ms, &[], root_hash),
            ],
        );
        let parsed = parse_push_body(&body).unwrap();
        let mut store = empty_store();
        let report = push_stream(&mut store, "my-org", "my-repo", parsed)
            .await
            .unwrap();
        assert_eq!(report.refs[0].name, "refs/heads/main");
        assert_eq!(
            report.refs[0].commit.as_deref(),
            Some(hex(&commit).as_str())
        );
        assert_eq!(store.refs.len(), 1);
        assert_eq!(store.refs[0].name, "refs/heads/main");
        assert_eq!(store.refs[0].commit, commit);
        assert_eq!(store.blobs.get(&blob_hash), Some(&blob_payload));
        assert!(store.commits.contains_key(&commit));
        let payload_bytes = u64::try_from(blob_payload.len()).unwrap();
        assert_eq!(
            store.region_byte_sizes.get(&region_hash),
            Some(&payload_bytes)
        );
        assert_eq!(store.dim_byte_sizes.get(&dim_hash), Some(&payload_bytes));

        // A child commit only needs to upload the commit record.
        let child_time = created_at_ms + 1;
        let child = commit_hash(&[CommitId(commit)], child_time, RootHash::new(root_hash)).0;
        let commands = serde_json::json!([{
            "ref": "refs/heads/main",
            "old": hex(&commit),
            "new": hex(&child),
            "force": false,
        }]);
        let body = push_body(
            &commands,
            &[push_commit(child, child_time, &[commit], root_hash)],
        );
        let parsed = parse_push_body(&body).unwrap();
        push_stream(&mut store, "my-org", "my-repo", parsed)
            .await
            .unwrap();
        assert_eq!(
            store
                .refs
                .iter()
                .find(|entry| entry.name == ACTIVE_FULL_REF)
                .map(|entry| entry.commit),
            Some(child)
        );
        assert!(
            store.tree_requests.borrow().is_empty(),
            "push existence checks must not load tree node payloads"
        );

        // A rewind is refused without force and the ref stays put.
        let rewind = serde_json::json!([{
            "ref": "refs/heads/main",
            "old": hex(&child),
            "new": hex(&commit),
            "force": false,
        }]);
        let body = push_body(&rewind, &[]);
        let parsed = parse_push_body(&body).unwrap();
        let failure = push_stream(&mut store, "my-org", "my-repo", parsed)
            .await
            .err()
            .unwrap();
        assert_eq!(failure.status, 409);
        assert_eq!(failure.error.code, "not_continuing");
        assert_eq!(
            store
                .refs
                .iter()
                .find(|entry| entry.name == ACTIVE_FULL_REF)
                .map(|entry| entry.commit),
            Some(child)
        );

        // A stale old hash is a CAS conflict.
        let stale = serde_json::json!([{
            "ref": "refs/heads/main",
            "old": hex(&commit),
            "new": hex(&child),
            "force": true,
        }]);
        let body = push_body(&stale, &[]);
        let parsed = parse_push_body(&body).unwrap();
        let failure = push_stream(&mut store, "my-org", "my-repo", parsed)
            .await
            .err()
            .unwrap();
        assert_eq!(failure.status, 409);
        assert_eq!(failure.error.code, "ref_changed");

        // The active ref cannot be deleted.
        let delete_active = serde_json::json!([{
            "ref": "refs/heads/main",
            "old": hex(&child),
            "new": null,
            "force": false,
        }]);
        let body = push_body(&delete_active, &[]);
        let parsed = parse_push_body(&body).unwrap();
        let failure = push_stream(&mut store, "my-org", "my-repo", parsed)
            .await
            .err()
            .unwrap();
        assert_eq!(failure.status, 409);
        assert_eq!(failure.error.code, "active_ref_protected");

        // A non-active branch can be created and deleted.
        let create_feature = serde_json::json!([{
            "ref": "refs/heads/feature",
            "old": null,
            "new": hex(&commit),
            "force": false,
        }]);
        let body = push_body(&create_feature, &[]);
        let parsed = parse_push_body(&body).unwrap();
        push_stream(&mut store, "my-org", "my-repo", parsed)
            .await
            .unwrap();
        let delete_feature = serde_json::json!([{
            "ref": "refs/heads/feature",
            "old": hex(&commit),
            "new": null,
            "force": false,
        }]);
        let body = push_body(&delete_feature, &[]);
        let parsed = parse_push_body(&body).unwrap();
        push_stream(&mut store, "my-org", "my-repo", parsed)
            .await
            .unwrap();
        assert!(
            store
                .refs
                .iter()
                .all(|entry| entry.name != "refs/heads/feature")
        );
    }

    #[test]
    fn push_commit_timestamp_must_fit_an_exact_js_number() {
        let root = RootHash::new(hash(0x22));
        let max = MAX_SAFE_TIMESTAMP_MS;
        let max_id = commit_hash(&[], max, root);
        assert!(
            decode_push_commit(CommitRecord {
                id: max_id,
                created_at_ms: max,
                parents: Vec::new(),
                root,
            })
            .is_ok()
        );

        let too_large = max + 1;
        let id = commit_hash(&[], too_large, root);
        let failure = decode_push_commit(CommitRecord {
            id,
            created_at_ms: too_large,
            parents: Vec::new(),
            root,
        })
        .err()
        .unwrap();
        assert_eq!(failure.status, 422);
        assert_eq!(failure.error.code, "invalid_commit");
    }

    #[test]
    fn push_statement_budget_counts_guards_objects_and_parent_edges() {
        let command = PushCommandWrite {
            name: Ref::branch(RefName::parse("main").unwrap()),
            old: None,
            new: Some(hash(0x01)),
        };
        let commit = Commit::new(
            CommitId(hash(0x05)),
            1_000,
            vec![CommitId(hash(0x06)), CommitId(hash(0x07))],
            RootHash::new(hash(0x08)),
        );
        let mut writes = PushWrites {
            blobs: vec![(hash(0x02), Vec::new())],
            roots: vec![(hash(0x03), Vec::new())],
            dims: vec![(hash(0x04), Vec::new())],
            regions: vec![(hash(0x09), Vec::new())],
            region_sizes: Vec::new(),
            dim_sizes: Vec::new(),
            commits: vec![(hash(0x05), commit, vec![hash(0x06), hash(0x07)])],
            commands: vec![command],
        };
        assert_eq!(push_statement_count(&writes), 9);
        assert!(check_push_statement_budget(&writes).is_ok());

        writes.region_sizes = vec![(hash(0x0b), 10)];
        writes.dim_sizes = vec![(hash(0x0c), 20)];
        assert_eq!(push_statement_count(&writes), 11);

        writes.blobs = vec![(hash(0x0a), Vec::new()); MAX_PUSH_STATEMENTS];
        let failure = check_push_statement_budget(&writes).err().unwrap();
        assert_eq!(failure.status, 422);
        assert_eq!(failure.error.code, "payload_too_large");
    }

    #[tokio::test]
    async fn push_access_query_checks_repository_existence_and_membership() {
        use crate::routes::test_support;

        let pool = test_support::pool().await;
        let organization = Uuid::now_v7();
        let history = Uuid::now_v7();
        let repository_id = Uuid::now_v7();
        let user_id = Uuid::now_v7();
        test_support::seed_user(&pool, &user_id, "alice").await;
        test_support::seed_organization(&pool, &organization, "my-org").await;
        test_support::seed_history(&pool, &history).await;
        test_support::seed_repository(&pool, &organization, &repository_id, &history, "my-repo")
            .await;

        let access = |org: &'static str, repo: &'static str, user: Uuid| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, i64>(SELECT_PUSH_ACCESS)
                    .bind(org)
                    .bind(repo)
                    .bind(user.as_bytes().to_vec())
                    .fetch_optional(&pool)
                    .await
                    .unwrap()
            }
        };

        assert_eq!(access("my-org", "missing", user_id).await, None);
        assert_eq!(access("my-org", "my-repo", user_id).await, Some(0));

        sqlx::query("INSERT INTO organization_members (organization_id, user_id) VALUES (?, ?)")
            .bind(organization.as_bytes().to_vec())
            .bind(user_id.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(access("my-org", "my-repo", user_id).await, Some(1));
    }

    #[test]
    fn push_commands_record_reports_its_own_oversized_list_message() {
        let commands: Vec<serde_json::Value> = (0..=MAX_LIST_HASHES)
            .map(|index| {
                serde_json::json!({
                    "ref": format!("refs/heads/b{index}"),
                    "old": null,
                    "new": null,
                })
            })
            .collect();
        let payload = serde_json::to_vec(&serde_json::json!({ "commands": commands })).unwrap();
        let failure = parse_commands(&payload).err().unwrap();
        assert_eq!(failure.status, 422);
        assert_eq!(failure.error.code, "invalid_request");
        assert!(failure.error.message.contains("commands record lists"));
        assert!(!failure.error.message.contains("commits"));
    }

    #[tokio::test]
    async fn guard_ref_aborts_a_stale_cas_and_marks_the_conflict() {
        use crate::routes::test_support;

        let pool = test_support::pool().await;
        let organization = Uuid::now_v7();
        let history = Uuid::now_v7();
        let repository_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization, "my-org").await;
        test_support::seed_history(&pool, &history).await;
        test_support::seed_repository(&pool, &organization, &repository_id, &history, "my-repo")
            .await;
        let repo_id = repository_id.as_bytes().to_vec();

        let root = hash(0x01);
        let old = hash(0x02);
        let new = hash(0x03);
        sqlx::query("INSERT INTO root_tree (history_id, hash, node) VALUES (?, ?, ?)")
            .bind(history.as_bytes().to_vec())
            .bind(root.to_vec())
            .bind(vec![0u8])
            .execute(&pool)
            .await
            .unwrap();
        for commit in [old, new] {
            sqlx::query(
                "INSERT INTO commits (history_id, commit_hash, created_at_ms, root_hash)
                 VALUES (?, ?, 1, ?)",
            )
            .bind(history.as_bytes().to_vec())
            .bind(commit.to_vec())
            .bind(root.to_vec())
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
             VALUES (?, ?, ?, ?, 1)",
        )
        .bind(repo_id.clone())
        .bind(history.as_bytes().to_vec())
        .bind(ACTIVE_FULL_REF)
        .bind(old.to_vec())
        .execute(&pool)
        .await
        .unwrap();

        let apply_batch = |old: Option<Hash>, new: Hash| {
            let pool = pool.clone();
            let repo_id = repo_id.clone();
            async move {
                let mut tx = pool.begin().await.unwrap();
                let guard = sqlx::query_scalar::<_, i64>(GUARD_REF)
                    .bind(repo_id.clone())
                    .bind(ACTIVE_FULL_REF)
                    .bind(old.map(|hash| hash.to_vec()))
                    .fetch_one(&mut *tx)
                    .await;
                if let Err(error) = guard {
                    tx.rollback().await.unwrap();
                    return Err(error);
                }
                sqlx::query(UPDATE_REF)
                    .bind(new.to_vec())
                    .bind(repo_id)
                    .bind(ACTIVE_FULL_REF)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                Ok::<(), sqlx::Error>(())
            }
        };

        let stored_ref = || {
            let pool = pool.clone();
            let repo_id = repo_id.clone();
            async move {
                sqlx::query_scalar::<_, Vec<u8>>(
                    "SELECT commit_hash FROM refs WHERE repository_id = ? AND name = ?",
                )
                .bind(repo_id)
                .bind(ACTIVE_FULL_REF)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };

        assert!(GUARD_REF.contains(REF_CHANGED_GUARD_MARKER));
        apply_batch(Some(old), new).await.unwrap();
        assert_eq!(stored_ref().await, new.to_vec());

        let error = apply_batch(Some(old), old).await.unwrap_err();
        assert!(
            is_ref_changed_message(&error.to_string()),
            "guard error was {error:?}"
        );
        assert!(!is_ref_changed_message("malformed JSON"));
        assert_eq!(stored_ref().await, new.to_vec());
    }

    #[tokio::test]
    async fn push_rejects_invalid_blobs_and_missing_objects() {
        let (blob_hash, blob_payload) = valid_blob_fixture();
        let (root_hash, _root, _dim_hash, _dim, _region_hash, _region) = tree_fixture(blob_hash);
        let created_at_ms = 1_700_000_000_000u64;
        let commit = commit_hash(&[], created_at_ms, RootHash::new(root_hash)).0;
        let commands = serde_json::json!([{
            "ref": "refs/heads/main",
            "old": null,
            "new": hex(&commit),
            "force": false,
        }]);

        // A blob whose bytes do not decode/normalize to its key is refused.
        let bad_blob = b"not a chunk".to_vec();
        let body = push_body(
            &commands,
            &[ObjectRecord::Blob {
                hash: ChunkHash::new(blob_hash),
                payload: bad_blob,
            }],
        );
        let failure = parse_push_body(&body).err().unwrap();
        assert_eq!(failure.status, 422);
        assert_eq!(failure.error.code, "invalid_blob");

        // Missing a referenced tree node fails before anything is stored.
        let body = push_body(
            &commands,
            &[
                ObjectRecord::Blob {
                    hash: ChunkHash::new(blob_hash),
                    payload: blob_payload,
                },
                push_commit(commit, created_at_ms, &[], root_hash),
            ],
        );
        let parsed = parse_push_body(&body).unwrap();
        let mut store = empty_store();
        let failure = push_stream(&mut store, "my-org", "my-repo", parsed)
            .await
            .err()
            .unwrap();
        assert_eq!(failure.status, 422);
        assert_eq!(failure.error.code, "missing_object");
        assert!(store.refs.is_empty());
        assert!(store.blobs.is_empty());
        assert!(store.commits.is_empty());
    }

    #[tokio::test]
    async fn rejects_objects_over_the_size_cap() {
        let (mut store, commit, _root_hash) = fixture_store();
        let oversized = usize::try_from(MAX_OBJECT_LEN).unwrap() + 1;
        store.blobs.insert(hash(0xaa), vec![0u8; oversized]);
        let request = FetchRequest {
            want: vec![hex(&commit)],
            have: Vec::new(),
        };
        let failure = fetch_stream(&store, "my-org", "my-repo", &request)
            .await
            .err()
            .unwrap();
        assert_eq!(failure.status, 413);
        assert_eq!(failure.error.code, "response_too_large");
    }

    #[test]
    fn rejects_responses_over_the_response_cap() {
        let record = ObjectRecord::Commit(CommitRecord {
            id: CommitId(hash(0x11)),
            created_at_ms: 1,
            parents: Vec::new(),
            root: RootHash::new(hash(0x22)),
        });
        let mut out = vec![0u8; MAX_RESPONSE_LEN];
        let failure = write_record(&mut out, &record).err().unwrap();
        assert_eq!(failure.status, 413);
        assert_eq!(failure.error.code, "response_too_large");
    }

    #[test]
    fn computed_record_sizes_match_postcard_encoding() {
        for payload_len in [0usize, 1, 127, 128, 16_383, 16_384] {
            let payload = vec![0u8; payload_len];
            let records = [
                ObjectRecord::Blob {
                    hash: ChunkHash::new(hash(0x01)),
                    payload: payload.clone(),
                },
                ObjectRecord::Root {
                    hash: RootHash::new(hash(0x02)),
                    payload: payload.clone(),
                },
                ObjectRecord::Dim {
                    hash: DimHash::new(hash(0x03)),
                    payload: payload.clone(),
                },
                ObjectRecord::Region {
                    hash: RegionHash::new(hash(0x04)),
                    payload,
                },
            ];
            for record in records {
                assert_eq!(
                    record_encoded_len(&record).unwrap(),
                    postcard::serialized_size(&record).unwrap(),
                    "record length mismatch for payload of {payload_len} bytes"
                );
            }
        }
        let commit = ObjectRecord::Commit(CommitRecord {
            id: CommitId(hash(0x11)),
            created_at_ms: 42,
            parents: vec![CommitId(hash(0x12)), CommitId(hash(0x13))],
            root: RootHash::new(hash(0x22)),
        });
        assert_eq!(
            record_encoded_len(&commit).unwrap(),
            postcard::serialized_size(&commit).unwrap()
        );
        let commands = ObjectRecord::Commands(String::from("cmd"));
        assert_eq!(
            record_encoded_len(&commands).unwrap(),
            postcard::serialized_size(&commands).unwrap()
        );
    }

    #[tokio::test]
    async fn returns_empty_when_have_closure_covers_want() {
        let (mut store, base_commit, root_hash) = fixture_store();
        let child_created = 1_700_000_000_002;
        let child = commit_hash(
            &[CommitId(base_commit)],
            child_created,
            RootHash::new(root_hash),
        )
        .0;
        store.commits.insert(
            child,
            CommitRow {
                created_at_ms: child_created,
                root: root_hash,
            },
        );
        store.parents.insert(child, vec![base_commit]);
        store.refs.push(RefEntry {
            name: "refs/heads/feature".to_owned(),
            commit: child,
            created_at_ms: 2,
        });
        // The closure already covers the want, so the endpoints must not load
        // tree nodes or blobs to build an empty response.
        store.roots.clear();
        store.dims.clear();
        store.regions.clear();
        store.blobs.clear();

        let request = FetchRequest {
            want: vec![hex(&base_commit)],
            have: vec![hex(&child)],
        };
        let bytes = fetch_stream(&store, "my-org", "my-repo", &request)
            .await
            .unwrap();
        assert_eq!(bytes, Vec::<u8>::new());
    }

    #[tokio::test]
    async fn recursive_closure_query_walks_parents_in_one_statement() {
        use crate::routes::test_support;

        let pool = test_support::pool().await;
        let history = Uuid::now_v7();
        test_support::seed_history(&pool, &history).await;
        let root = hash(0xee);
        sqlx::query("INSERT INTO root_tree (history_id, hash, node) VALUES (?, ?, ?)")
            .bind(history.as_bytes().to_vec())
            .bind(root.to_vec())
            .bind(vec![0u8])
            .execute(&pool)
            .await
            .unwrap();
        for (index, commit) in [hash(0xaa), hash(0xbb), hash(0xcc), hash(0xdd)]
            .into_iter()
            .enumerate()
        {
            sqlx::query(
                "INSERT INTO commits (history_id, commit_hash, created_at_ms, root_hash)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(history.as_bytes().to_vec())
            .bind(commit.to_vec())
            .bind(i64::try_from(index).unwrap() + 1)
            .bind(root.to_vec())
            .execute(&pool)
            .await
            .unwrap();
        }
        for (child, parent) in [
            (hash(0xbb), hash(0xaa)),
            (hash(0xcc), hash(0xbb)),
            (hash(0xdd), hash(0xaa)),
        ] {
            sqlx::query(
                "INSERT INTO commit_parents (history_id, commit_hash, parent_hash)
                 VALUES (?, ?, ?)",
            )
            .bind(history.as_bytes().to_vec())
            .bind(child.to_vec())
            .bind(parent.to_vec())
            .execute(&pool)
            .await
            .unwrap();
        }

        let sql = closure_sql(2);
        assert!(sql.contains(&format!("LIMIT {}", MAX_CLOSURE_COMMITS + 1)));
        let plan_rows = sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}")))
            .bind(hash(0xcc).to_vec())
            .bind(hash(0xdd).to_vec())
            .bind(history.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        let plan: Vec<String> = plan_rows
            .iter()
            .map(|row| row.get::<String, _>("detail"))
            .collect();
        assert!(
            plan.iter().any(|step| {
                step.contains("SEARCH commit_parents") && step.contains("commit_hash=?")
            }),
            "recursive closure must seek commit_parents by primary key, got {plan:?}"
        );
        assert!(
            !plan
                .iter()
                .any(|step| step.contains("commit_parents_parent_idx")),
            "recursive closure must not scan every edge in the history, got {plan:?}"
        );
        let rows: Vec<Vec<u8>> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(hash(0xcc).to_vec())
            .bind(hash(0xdd).to_vec())
            .bind(history.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        let got: BTreeSet<Hash> = rows
            .into_iter()
            .map(|bytes| bytes.try_into().unwrap())
            .collect();
        assert_eq!(
            got,
            [hash(0xaa), hash(0xbb), hash(0xcc), hash(0xdd)]
                .into_iter()
                .collect()
        );
    }

    #[tokio::test]
    async fn migration_scopes_objects_to_the_history_and_cascades() {
        use crate::routes::test_support;

        let pool = test_support::pool().await;
        let organization = Uuid::now_v7();
        let history = Uuid::now_v7();
        let repository_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization, "org").await;
        test_support::seed_history(&pool, &history).await;
        test_support::seed_repository(&pool, &organization, &repository_id, &history, "repo").await;

        let commit = hash(0xaa);
        let root = hash(0xbb);
        sqlx::query("INSERT INTO root_tree (history_id, hash, node) VALUES (?, ?, ?)")
            .bind(history.as_bytes().to_vec())
            .bind(root.to_vec())
            .bind(vec![1u8, 2, 3])
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO commits (history_id, commit_hash, created_at_ms, root_hash)
             VALUES (?, ?, 1, ?)",
        )
        .bind(history.as_bytes().to_vec())
        .bind(commit.to_vec())
        .bind(root.to_vec())
        .execute(&pool)
        .await
        .unwrap();

        for sql in [
            "INSERT INTO dim_tree (history_id, hash, node) VALUES (?, ?, ?)",
            "INSERT INTO region_tree (history_id, hash, node) VALUES (?, ?, ?)",
            "INSERT INTO blobs (history_id, hash, payload) VALUES (?, ?, ?)",
        ] {
            sqlx::query(sql)
                .bind(history.as_bytes().to_vec())
                .bind(hash(0xcc).to_vec())
                .bind(vec![1u8, 2, 3])
                .execute(&pool)
                .await
                .unwrap();
        }
        for sql in [
            "INSERT INTO dim_tree_sizes (history_id, hash, bytes) VALUES (?, ?, 3)",
            "INSERT INTO region_tree_sizes (history_id, hash, bytes) VALUES (?, ?, 3)",
        ] {
            sqlx::query(sql)
                .bind(history.as_bytes().to_vec())
                .bind(hash(0xcc).to_vec())
                .execute(&pool)
                .await
                .unwrap();
        }

        // Another history's identical hashes stay isolated.
        let other_history = Uuid::now_v7();
        test_support::seed_history(&pool, &other_history).await;
        let duplicate =
            sqlx::query("INSERT INTO blobs (history_id, hash, payload) VALUES (?, ?, ?)")
                .bind(other_history.as_bytes().to_vec())
                .bind(hash(0xcc).to_vec())
                .bind(vec![9u8])
                .execute(&pool)
                .await;
        assert!(duplicate.is_ok());

        sqlx::query("DELETE FROM repositories WHERE id = ?")
            .bind(repository_id.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM histories WHERE id = ?")
            .bind(history.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        for sql in [
            "SELECT COUNT(*) FROM commits WHERE history_id = ?",
            "SELECT COUNT(*) FROM root_tree WHERE history_id = ?",
            "SELECT COUNT(*) FROM dim_tree WHERE history_id = ?",
            "SELECT COUNT(*) FROM region_tree WHERE history_id = ?",
            "SELECT COUNT(*) FROM blobs WHERE history_id = ?",
            "SELECT COUNT(*) FROM dim_tree_sizes WHERE history_id = ?",
            "SELECT COUNT(*) FROM region_tree_sizes WHERE history_id = ?",
        ] {
            let remaining: i64 = sqlx::query_scalar(sql)
                .bind(history.as_bytes().to_vec())
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(remaining, 0, "{sql} must cascade with its history");
        }
    }
}
