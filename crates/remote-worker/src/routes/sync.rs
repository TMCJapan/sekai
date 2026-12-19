//! Remote sync protocol: `GET {base}/info/refs`, `POST {base}/fetch`, and
//! `POST {base}/push` (ADR-0041).
//!
//! Objects live in D1 scoped to the fork network's shared history
//! (`migrations/0008_objects.sql`). Fetch validates the want/have request,
//! gates wanted commits on reachability from the repository's own refs
//! (ADR-0050), subtracts the `have` closure, and returns the remaining
//! commits, snapshot-tree nodes, and chunk blobs in the typed object stream
//! the remote client verifies. Push verifies the uploaded object stream and
//! applies compare-and-swap ref commands atomically.

use std::collections::{BTreeMap, BTreeSet};

use sekai_anvil::{Chunk, decompress_into};
use sekai_storage::{DimNode, RegionNode, RootNode, commit_hash};
use sekai_util::{
    ChunkHash, Commit, CommitId, DimHash, Ref, RefKind, RefName, RegionHash, RegionKind, RootHash,
    hash_bytes,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::{
    D1Database, D1PreparedStatement, D1Type, Request, Response, Result, RouteContext, console_log,
    wasm_bindgen::JsValue,
};

use super::DB_BINDING;
use crate::error::ApiError;
use crate::origin::AllowedOrigin;

/// The only wire protocol version this server speaks.
const PROTOCOL_VERSION: u32 = 1;
/// Snapshot/commit wire format version, matching the local store format.
const SCHEMA_VERSION: u32 = 8;
/// The hash algorithm named by every advertisement.
const HASH_ALGORITHM: &str = "blake3-256";
/// The repository's default active branch, advertised as its short name.
const ACTIVE_SHORT_REF: &str = "main";
/// The stored full refname of the default active branch.
const ACTIVE_FULL_REF: &str = "refs/heads/main";

/// Object-stream record kinds shared with the client wire codec.
const RECORD_COMMANDS: u8 = 0;
const RECORD_BLOB: u8 = 1;
const RECORD_ROOT: u8 = 2;
const RECORD_DIM: u8 = 3;
const RECORD_REGION: u8 = 4;
const RECORD_COMMIT: u8 = 5;

/// Length of a record header: kind (1) + hash (32) + payload length (8).
const RECORD_HEADER_LEN: usize = 1 + 32 + 8;

/// Largest single object payload served, matching the client's cap.
const MAX_OBJECT_LEN: u64 = 512 * 1024 * 1024;
/// Largest complete fetch response body served, matching the client's cap.
const MAX_RESPONSE_LEN: usize = 1024 * 1024 * 1024;
/// Largest number of entries accepted in one want or have list.
const MAX_LIST_HASHES: usize = 100_000;
/// Bound on bound parameters per D1 statement (D1 limits bound parameters).
const QUERY_BATCH: usize = 64;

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
#[derive(Debug, Clone, Copy)]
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

    async fn tree_nodes(
        &self,
        history_id: &Uuid,
        table: TreeTable,
        hashes: &BTreeSet<Hash>,
    ) -> std::result::Result<BTreeMap<Hash, Vec<u8>>, Failure>;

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

fn invalid_list(field: &str, len: usize) -> Failure {
    Failure {
        status: 422,
        error: ApiError {
            code: "invalid_request",
            message: format!("{field} lists {len} commits, exceeding {MAX_LIST_HASHES}"),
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
struct NodeDbRow {
    hash: Vec<u8>,
    node: Vec<u8>,
}

#[derive(Deserialize)]
struct BlobDbRow {
    hash: Vec<u8>,
    payload: Vec<u8>,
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
        for chunk in all.chunks(QUERY_BATCH) {
            let sql = format!(
                "SELECT commit_hash, created_at_ms, root_hash FROM commits \
                 WHERE history_id = ? AND commit_hash IN ({})",
                placeholders(chunk.len())
            );
            let mut binds = Vec::with_capacity(chunk.len() + 1);
            binds.push(D1Type::Blob(history_id.as_bytes()));
            for hash in chunk {
                binds.push(D1Type::Blob(&hash[..]));
            }
            let rows: Vec<CommitDbRow> = query_rows(self.db, &sql, &binds).await?;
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
        for chunk in all.chunks(QUERY_BATCH) {
            let sql = format!(
                "SELECT commit_hash, parent_hash FROM commit_parents \
                 WHERE history_id = ? AND commit_hash IN ({}) \
                 ORDER BY commit_hash, parent_hash",
                placeholders(chunk.len())
            );
            let mut binds = Vec::with_capacity(chunk.len() + 1);
            binds.push(D1Type::Blob(history_id.as_bytes()));
            for hash in chunk {
                binds.push(D1Type::Blob(&hash[..]));
            }
            let rows: Vec<ParentDbRow> = query_rows(self.db, &sql, &binds).await?;
            for row in rows {
                let child = hash_from_vec(row.commit_hash)?;
                let parent = hash_from_vec(row.parent_hash)?;
                out.entry(child).or_default().push(parent);
            }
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
        for chunk in all.chunks(QUERY_BATCH) {
            let sql = format!(
                "SELECT hash, node FROM {} \
                 WHERE history_id = ? AND hash IN ({})",
                table.name(),
                placeholders(chunk.len())
            );
            let mut binds = Vec::with_capacity(chunk.len() + 1);
            binds.push(D1Type::Blob(history_id.as_bytes()));
            for hash in chunk {
                binds.push(D1Type::Blob(&hash[..]));
            }
            let rows: Vec<NodeDbRow> = query_rows(self.db, &sql, &binds).await?;
            for row in rows {
                out.insert(hash_from_vec(row.hash)?, row.node);
            }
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
        for chunk in all.chunks(QUERY_BATCH) {
            let sql = format!(
                "SELECT hash, payload FROM blobs \
                 WHERE history_id = ? AND hash IN ({})",
                placeholders(chunk.len())
            );
            let mut binds = Vec::with_capacity(chunk.len() + 1);
            binds.push(D1Type::Blob(history_id.as_bytes()));
            for hash in chunk {
                binds.push(D1Type::Blob(&hash[..]));
            }
            let rows: Vec<BlobDbRow> = query_rows(self.db, &sql, &binds).await?;
            for row in rows {
                out.insert(hash_from_vec(row.hash)?, row.payload);
            }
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
        schema_version: SCHEMA_VERSION,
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
        return Err(invalid_list(field, raw.len()));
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

/// Commits, tree nodes, and blobs reachable from a set of roots through
/// parent links only.
async fn commit_closure<S: FetchStore>(
    store: &S,
    history_id: &Uuid,
    roots: &BTreeSet<Hash>,
) -> std::result::Result<BTreeSet<Hash>, Failure> {
    let mut seen = BTreeSet::new();
    let mut frontier = roots.clone();
    while !frontier.is_empty() {
        let next: BTreeSet<Hash> = frontier
            .iter()
            .copied()
            .filter(|hash| !seen.contains(hash))
            .collect();
        if next.is_empty() {
            break;
        }
        seen.extend(next.iter().copied());
        let parents = store.parents(history_id, &next).await?;
        frontier = parents.into_values().flatten().collect();
    }
    Ok(seen)
}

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

fn dim_children(hash: Hash, node: &[u8]) -> std::result::Result<Vec<Hash>, Failure> {
    let decoded = DimNode::decode(node, DimHash::new(hash))
        .map_err(|err| storage_failure(format!("dim tree {} is invalid: {err}", hex_hash(hash))))?;
    Ok(decoded
        .entries()
        .iter()
        .map(|entry| *entry.hash().as_bytes())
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

/// Object hashes already present in the `have` closure, used to subtract
/// unchanged trees and blobs from the fetch response.
#[derive(Debug, Default)]
struct ObjectSets {
    roots: BTreeSet<Hash>,
    dims: BTreeSet<Hash>,
    regions: BTreeSet<Hash>,
    blobs: BTreeSet<Hash>,
}

async fn collect_have_objects<S: FetchStore>(
    store: &S,
    history_id: &Uuid,
    root_hashes: BTreeSet<Hash>,
) -> std::result::Result<ObjectSets, Failure> {
    let mut objects = ObjectSets {
        roots: root_hashes,
        ..ObjectSets::default()
    };
    if objects.roots.is_empty() {
        return Ok(objects);
    }
    let root_nodes = store
        .tree_nodes(history_id, TreeTable::Root, &objects.roots)
        .await?;
    let mut dims = BTreeSet::new();
    for (hash, node) in root_nodes {
        dims.extend(root_children(hash, &node)?);
    }
    objects.dims = dims;
    if objects.dims.is_empty() {
        return Ok(objects);
    }
    let dim_nodes = store
        .tree_nodes(history_id, TreeTable::Dim, &objects.dims)
        .await?;
    let mut regions = BTreeSet::new();
    for (hash, node) in dim_nodes {
        regions.extend(dim_children(hash, &node)?);
    }
    objects.regions = regions;
    if objects.regions.is_empty() {
        return Ok(objects);
    }
    let region_nodes = store
        .tree_nodes(history_id, TreeTable::Region, &objects.regions)
        .await?;
    let mut blobs = BTreeSet::new();
    for (hash, node) in region_nodes {
        blobs.extend(region_children(hash, &node)?);
    }
    objects.blobs = blobs;
    Ok(objects)
}

struct WantObjects {
    roots: BTreeMap<Hash, Vec<u8>>,
    dims: BTreeMap<Hash, Vec<u8>>,
    regions: BTreeMap<Hash, Vec<u8>>,
    blobs: BTreeMap<Hash, Vec<u8>>,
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

async fn collect_want_objects<S: FetchStore>(
    store: &S,
    history_id: &Uuid,
    root_hashes: &BTreeSet<Hash>,
    have: &ObjectSets,
) -> std::result::Result<WantObjects, Failure> {
    let roots_requested: BTreeSet<Hash> = root_hashes.difference(&have.roots).copied().collect();
    let roots = store
        .tree_nodes(history_id, TreeTable::Root, &roots_requested)
        .await?;
    require_loaded(&roots_requested, &roots, "root tree node")?;

    let mut dims_requested = BTreeSet::new();
    for (hash, node) in &roots {
        for child in root_children(*hash, node)? {
            if !have.dims.contains(&child) {
                dims_requested.insert(child);
            }
        }
    }
    let dims = store
        .tree_nodes(history_id, TreeTable::Dim, &dims_requested)
        .await?;
    require_loaded(&dims_requested, &dims, "dim tree node")?;

    let mut regions_requested = BTreeSet::new();
    for (hash, node) in &dims {
        for child in dim_children(*hash, node)? {
            if !have.regions.contains(&child) {
                regions_requested.insert(child);
            }
        }
    }
    let regions = store
        .tree_nodes(history_id, TreeTable::Region, &regions_requested)
        .await?;
    require_loaded(&regions_requested, &regions, "region tree node")?;

    let mut blobs_requested = BTreeSet::new();
    for (hash, node) in &regions {
        for child in region_children(*hash, node)? {
            if !have.blobs.contains(&child) {
                blobs_requested.insert(child);
            }
        }
    }
    let blobs = store.blobs(history_id, &blobs_requested).await?;
    require_loaded(&blobs_requested, &blobs, "blob")?;

    Ok(WantObjects {
        roots,
        dims,
        regions,
        blobs,
    })
}

fn encode_commit_payload(
    parents: &[Hash],
    created_at_ms: u64,
    root: Hash,
) -> std::result::Result<Vec<u8>, Failure> {
    let count = u64::try_from(parents.len())
        .map_err(|_| storage_failure("commit parent count overflow"))?;
    let mut payload = Vec::with_capacity(8 + parents.len() * 32 + 8 + 32);
    payload.extend_from_slice(&count.to_be_bytes());
    for parent in parents {
        payload.extend_from_slice(parent);
    }
    payload.extend_from_slice(&created_at_ms.to_be_bytes());
    payload.extend_from_slice(&root);
    Ok(payload)
}

fn write_record(
    out: &mut Vec<u8>,
    kind: u8,
    hash: &Hash,
    payload: &[u8],
) -> std::result::Result<(), Failure> {
    let len = u64::try_from(payload.len())
        .map_err(|_| storage_failure("object payload length overflow"))?;
    if len > MAX_OBJECT_LEN {
        return Err(storage_failure(format!(
            "object {} payload of {len} bytes exceeds cap {MAX_OBJECT_LEN}",
            hex_hash(*hash)
        )));
    }
    let total = out
        .len()
        .checked_add(RECORD_HEADER_LEN)
        .and_then(|size| size.checked_add(payload.len()))
        .ok_or_else(|| storage_failure("fetch response length overflow"))?;
    if total > MAX_RESPONSE_LEN {
        return Err(storage_failure(format!(
            "fetch response exceeds {MAX_RESPONSE_LEN} bytes"
        )));
    }
    out.reserve(RECORD_HEADER_LEN + payload.len());
    out.push(kind);
    out.extend_from_slice(hash);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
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
    let allowed_roots: BTreeSet<Hash> = refs.iter().map(|entry| entry.commit).collect();
    let allowed = commit_closure(store, &repository.history_id, &allowed_roots).await?;
    for &want in &parsed.want {
        if !allowed.contains(&want) {
            return Err(commit_not_found(want, organization, name));
        }
    }
    let want_closure = commit_closure(store, &repository.history_id, &parsed.want).await?;

    let have_rows = store.commits(&repository.history_id, &parsed.have).await?;
    let have_roots: BTreeSet<Hash> = have_rows.keys().copied().collect();
    let have_closure = commit_closure(store, &repository.history_id, &have_roots).await?;
    let have_all = store.commits(&repository.history_id, &have_closure).await?;
    let have_tree_roots: BTreeSet<Hash> = have_all.values().map(|row| row.root).collect();
    let have_objects = collect_have_objects(store, &repository.history_id, have_tree_roots).await?;

    let serve_commits: BTreeSet<Hash> = want_closure.difference(&have_closure).copied().collect();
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
    let objects =
        collect_want_objects(store, &repository.history_id, &tree_roots, &have_objects).await?;

    let mut out = Vec::new();
    for hash in &serve_commits {
        let row = commit_rows
            .get(hash)
            .ok_or_else(|| storage_failure("commit disappeared"))?;
        let parent_list = parents.get(hash).map_or(&[][..], Vec::as_slice);
        let payload = encode_commit_payload(parent_list, row.created_at_ms, row.root)?;
        write_record(&mut out, RECORD_COMMIT, hash, &payload)?;
    }
    for (hash, payload) in &objects.roots {
        write_record(&mut out, RECORD_ROOT, hash, payload)?;
    }
    for (hash, payload) in &objects.dims {
        write_record(&mut out, RECORD_DIM, hash, payload)?;
    }
    for (hash, payload) in &objects.regions {
        write_record(&mut out, RECORD_REGION, hash, payload)?;
    }
    for (hash, payload) in &objects.blobs {
        write_record(&mut out, RECORD_BLOB, hash, payload)?;
    }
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
    let body: FetchRequest = match req.json().await {
        Ok(body) => body,
        Err(err) => return bad_request(format!("invalid JSON body: {err}")).respond(),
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
    commits: Vec<(Hash, Commit, Vec<Hash>)>,
    commands: Vec<PushCommandWrite>,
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
        return Err(invalid_list("commands", body.commands.len()));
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
    let mut raw_nbt = Vec::new();
    decompress_into(payload, &mut raw_nbt).map_err(|err| {
        validation_failure(
            "invalid_blob",
            format!(
                "blob {} is not a decodable chunk payload: {err}",
                hex_hash(hash)
            ),
        )
    })?;
    let raw_hash = ChunkHash::new(hash_bytes(&raw_nbt));
    if raw_hash == ChunkHash::new(hash)
        && Chunk::new(RegionKind::Entities, 0, 0, payload)
            .normalized_hash_from_nbt(&raw_nbt)
            .is_ok_and(|actual| actual == ChunkHash::new(hash))
    {
        return Ok(());
    }
    match Chunk::new(RegionKind::Region, 0, 0, payload).normalized_hash_from_nbt(&raw_nbt) {
        Ok(actual) if actual == ChunkHash::new(hash) => Ok(()),
        Ok(actual) => Err(validation_failure(
            "invalid_blob",
            format!(
                "blob {} normalized to {}, not its key",
                hex_hash(hash),
                actual
            ),
        )),
        Err(_) => Err(validation_failure(
            "invalid_blob",
            format!("blob {} is not a decodable chunk payload", hex_hash(hash)),
        )),
    }
}

fn decode_push_commit(hash: Hash, payload: &[u8]) -> std::result::Result<Commit, Failure> {
    const FIXED_LEN: usize = 8 + 8 + 32;
    if payload.len() < FIXED_LEN {
        return Err(validation_failure(
            "invalid_commit",
            format!(
                "commit record is too short: {} bytes, expected at least {FIXED_LEN}",
                payload.len()
            ),
        ));
    }
    let mut count_bytes = [0u8; 8];
    count_bytes.copy_from_slice(&payload[..8]);
    let count = u64::from_be_bytes(count_bytes);
    let count = usize::try_from(count).map_err(|_| {
        validation_failure(
            "invalid_commit",
            String::from("commit parent count overflow"),
        )
    })?;
    if count > 1 {
        return Err(validation_failure(
            "merge_commit",
            format!(
                "commit {} has {count} parents; merge commits are not supported",
                CommitId(hash)
            ),
        ));
    }
    let parents_len = count.checked_mul(32).ok_or_else(|| {
        validation_failure(
            "invalid_commit",
            String::from("commit parent list overflow"),
        )
    })?;
    let expected = 8usize
        .checked_add(parents_len)
        .and_then(|len| len.checked_add(8))
        .and_then(|len| len.checked_add(32))
        .ok_or_else(|| {
            validation_failure(
                "invalid_commit",
                String::from("commit payload length overflow"),
            )
        })?;
    if payload.len() != expected {
        return Err(validation_failure(
            "invalid_commit",
            format!(
                "commit record has {} bytes, expected {expected} for {count} parents",
                payload.len()
            ),
        ));
    }
    let mut parents = Vec::with_capacity(count);
    let mut offset = 8;
    for bytes in payload[offset..offset + parents_len].as_chunks::<32>().0 {
        parents.push(CommitId(*bytes));
    }
    if parents.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(validation_failure(
            "invalid_commit",
            String::from("commit parents must be strictly ascending (sorted and unique)"),
        ));
    }
    offset += parents_len;
    let mut time_bytes = [0u8; 8];
    time_bytes.copy_from_slice(&payload[offset..offset + 8]);
    let created_at_ms = u64::from_be_bytes(time_bytes);
    offset += 8;
    let mut root_bytes = [0u8; 32];
    root_bytes.copy_from_slice(&payload[offset..offset + 32]);
    let root = RootHash::new(root_bytes);
    let derived = commit_hash(&parents, created_at_ms, root);
    let id = CommitId(hash);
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
    let mut parsed = ParsedPush::default();
    let mut offset = 0usize;
    let mut seen_commands = false;
    while offset < body.len() {
        let remaining = body.len() - offset;
        if remaining < RECORD_HEADER_LEN {
            return Err(validation_failure(
                "truncated_stream",
                format!(
                    "truncated push stream header: {remaining} bytes remain, expected {RECORD_HEADER_LEN}"
                ),
            ));
        }
        let header = &body[offset..offset + RECORD_HEADER_LEN];
        let kind = header[0];
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&header[1..33]);
        let mut len_bytes = [0u8; 8];
        len_bytes.copy_from_slice(&header[33..41]);
        let len_raw = u64::from_be_bytes(len_bytes);
        if len_raw > MAX_OBJECT_LEN {
            return Err(validation_failure(
                "payload_too_large",
                format!("object payload too large: {len_raw} bytes exceeds cap {MAX_OBJECT_LEN}"),
            ));
        }
        let len = usize::try_from(len_raw).map_err(|_| {
            validation_failure(
                "payload_too_large",
                String::from("object payload length overflow"),
            )
        })?;
        offset += RECORD_HEADER_LEN;
        let end = offset.checked_add(len).ok_or_else(|| {
            validation_failure(
                "truncated_stream",
                String::from("object stream offset overflow"),
            )
        })?;
        if end > body.len() {
            return Err(validation_failure(
                "truncated_stream",
                format!(
                    "truncated object payload: need {len} bytes, only {} remain",
                    body.len() - offset
                ),
            ));
        }
        let payload = &body[offset..end];
        offset = end;
        if kind == RECORD_COMMANDS {
            if seen_commands {
                return Err(validation_failure(
                    "invalid_commands",
                    String::from("push body carries more than one commands record"),
                ));
            }
            parsed.commands = parse_commands(payload)?;
            seen_commands = true;
            continue;
        }
        if !seen_commands {
            return Err(validation_failure(
                "invalid_stream",
                String::from("push body must start with a commands record"),
            ));
        }
        match kind {
            RECORD_BLOB => {
                verify_blob(hash, payload)?;
                parsed.blobs.entry(hash).or_insert_with(|| payload.to_vec());
            }
            RECORD_ROOT => {
                let entry = decode_node_record("root", hash, payload.to_vec(), |bytes| {
                    RootNode::decode(bytes, RootHash::new(hash)).map(|_| ())
                })?;
                parsed.roots.entry(entry.0).or_insert(entry.1);
            }
            RECORD_DIM => {
                let entry = decode_node_record("dim", hash, payload.to_vec(), |bytes| {
                    DimNode::decode(bytes, DimHash::new(hash)).map(|_| ())
                })?;
                parsed.dims.entry(entry.0).or_insert(entry.1);
            }
            RECORD_REGION => {
                let entry = decode_node_record("region", hash, payload.to_vec(), |bytes| {
                    RegionNode::decode(bytes, RegionHash::new(hash)).map(|_| ())
                })?;
                parsed.regions.entry(entry.0).or_insert(entry.1);
            }
            RECORD_COMMIT => {
                let commit = decode_push_commit(hash, payload)?;
                parsed.commits.entry(hash).or_insert(commit);
            }
            other => {
                return Err(validation_failure(
                    "unknown_record",
                    format!("unknown push object stream record kind {other}"),
                ));
            }
        }
    }
    if !seen_commands {
        return Err(validation_failure(
            "invalid_stream",
            String::from("push body has no commands record"),
        ));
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
            .tree_nodes(history_id, TreeTable::Root, &needed_roots)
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
            .tree_nodes(history_id, TreeTable::Dim, &needed_dims)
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
            .tree_nodes(history_id, TreeTable::Region, &needed_regions)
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
    while let Some(hash) = stack.pop() {
        if hash == ancestor {
            return Ok(true);
        }
        if !seen.insert(hash) {
            continue;
        }
        if let Some(commit) = incoming.get(&hash) {
            for parent in &commit.parents {
                stack.push(parent.0);
            }
            continue;
        }
        let mut requested = BTreeSet::new();
        requested.insert(hash);
        let parents = store.parents(history_id, &requested).await?;
        if let Some(list) = parents.get(&hash) {
            stack.extend(list.iter().copied());
        }
    }
    Ok(false)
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

    let writes = PushWrites {
        blobs: parsed.blobs.into_iter().collect(),
        roots: parsed.roots.into_iter().collect(),
        dims: parsed.dims.into_iter().collect(),
        regions: parsed.regions.into_iter().collect(),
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

/// `POST /v1/repos/:organization/:name/push`: verify the object stream and
/// apply all compare-and-swap ref commands atomically.
pub async fn push(mut req: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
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
    let body = match req.bytes().await {
        Ok(body) => body,
        Err(err) => return bad_request(format!("cannot read push body: {err}")).respond(),
    };
    console_log!("POST /v1/repos/{organization}/{name}/push");
    let parsed = match parse_push_body(&body) {
        Ok(parsed) => parsed,
        Err(failure) => return failure.respond(),
    };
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
const GUARD_REF: &str = "\
SELECT CASE
    WHEN (SELECT commit_hash FROM refs WHERE repository_id = ?1 AND name = ?2) IS ?3
    THEN 1
    ELSE json('sekai push ref changed')
END";
const INSERT_REF: &str = "\
INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
VALUES (?1, ?2, ?3, ?4, ?5)";
const UPDATE_REF: &str = "\
UPDATE refs SET commit_hash = ?1 WHERE repository_id = ?2 AND name = ?3";
const DELETE_REF: &str = "\
DELETE FROM refs WHERE repository_id = ?1 AND name = ?2";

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

        match self.db.batch(statements).await {
            Ok(_) => Ok(()),
            Err(err) => {
                let message = err.to_string();
                if message.contains("malformed JSON") {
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
    use sekai_storage::commit_hash;
    use sekai_util::{Dimension, RegionKind, hash_bytes};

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
        blobs: BTreeMap<Hash, Vec<u8>>,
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

        async fn tree_nodes(
            &self,
            _history_id: &Uuid,
            table: TreeTable,
            hashes: &BTreeSet<Hash>,
        ) -> std::result::Result<BTreeMap<Hash, Vec<u8>>, Failure> {
            let source = match table {
                TreeTable::Root => &self.roots,
                TreeTable::Dim => &self.dims,
                TreeTable::Region => &self.regions,
            };
            Ok(subset_map(source, hashes))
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
            for (hash, node) in &writes.dims {
                self.dims.entry(*hash).or_insert_with(|| node.clone());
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

    type Record = (u8, Hash, Vec<u8>);

    fn decode_stream(bytes: &[u8]) -> Vec<Record> {
        let mut records = Vec::new();
        let mut offset = 0;
        while offset < bytes.len() {
            let header = &bytes[offset..offset + RECORD_HEADER_LEN];
            let kind = header[0];
            let mut hash = [0u8; 32];
            hash.copy_from_slice(&header[1..33]);
            let mut len = [0u8; 8];
            len.copy_from_slice(&header[33..41]);
            let len = usize::try_from(u64::from_be_bytes(len)).unwrap();
            offset += RECORD_HEADER_LEN;
            let payload = bytes[offset..offset + len].to_vec();
            offset += len;
            records.push((kind, hash, payload));
        }
        records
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
        assert_eq!(advertisement.protocol, 1);
        assert_eq!(advertisement.repository, "my-org/my-repo");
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
        let kinds: Vec<u8> = records.iter().map(|record| record.0).collect();
        assert_eq!(
            kinds,
            [
                RECORD_COMMIT,
                RECORD_ROOT,
                RECORD_DIM,
                RECORD_REGION,
                RECORD_BLOB
            ]
        );
        assert_eq!(records[0].1, commit);
        assert_eq!(records[0].2.len(), 8 + 8 + 32);
        assert_eq!(records[1].1, root_hash);
        assert_eq!(records[4].1, hash(0xaa));
        assert_eq!(records[4].2, b"captured chunk payload");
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
        assert_eq!(records[0].0, RECORD_COMMIT);
        assert_eq!(records[0].1, child);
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
            .filter(|record| record.0 == RECORD_BLOB)
            .map(|record| record.1)
            .collect();
        assert_eq!(blob_hashes, [second_blob]);
        assert!(!records.iter().any(|record| record.1 == shared_blob));
        assert!(records.iter().any(|record| record.0 == RECORD_COMMIT));
        assert!(records.iter().any(|record| record.0 == RECORD_ROOT));
        assert!(records.iter().any(|record| record.0 == RECORD_DIM));
        assert!(records.iter().any(|record| record.0 == RECORD_REGION));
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

    fn push_body(commands: &serde_json::Value, objects: &[(u8, Hash, Vec<u8>)]) -> Vec<u8> {
        let commands_json =
            serde_json::to_vec(&serde_json::json!({ "commands": commands })).unwrap();
        let mut body = Vec::new();
        write_record(&mut body, RECORD_COMMANDS, &[0u8; 32], &commands_json).unwrap();
        for (kind, hash, payload) in objects {
            write_record(&mut body, *kind, hash, payload).unwrap();
        }
        body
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

    #[tokio::test]
    async fn push_verifies_objects_and_applies_commands() {
        let (blob_hash, blob_payload) = valid_blob_fixture();
        let (root_hash, root, dim_hash, dim, region_hash, region) = tree_fixture(blob_hash);
        let created_at_ms = 1_700_000_000_000u64;
        let commit = commit_hash(&[], created_at_ms, RootHash::new(root_hash)).0;
        let commit_payload = encode_commit_payload(&[], created_at_ms, root_hash).unwrap();

        let commands = serde_json::json!([{
            "ref": "refs/heads/main",
            "old": null,
            "new": hex(&commit),
            "force": false,
        }]);
        let body = push_body(
            &commands,
            &[
                (RECORD_BLOB, blob_hash, blob_payload.clone()),
                (RECORD_REGION, region_hash, region),
                (RECORD_DIM, dim_hash, dim),
                (RECORD_ROOT, root_hash, root),
                (RECORD_COMMIT, commit, commit_payload),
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

        // A child commit only needs to upload the commit record.
        let child_time = created_at_ms + 1;
        let child = commit_hash(&[CommitId(commit)], child_time, RootHash::new(root_hash)).0;
        let child_payload = encode_commit_payload(&[commit], child_time, root_hash).unwrap();
        let commands = serde_json::json!([{
            "ref": "refs/heads/main",
            "old": hex(&commit),
            "new": hex(&child),
            "force": false,
        }]);
        let body = push_body(&commands, &[(RECORD_COMMIT, child, child_payload)]);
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

    #[tokio::test]
    async fn push_rejects_invalid_blobs_and_missing_objects() {
        let (blob_hash, blob_payload) = valid_blob_fixture();
        let (root_hash, _root, _dim_hash, _dim, _region_hash, _region) = tree_fixture(blob_hash);
        let created_at_ms = 1_700_000_000_000u64;
        let commit = commit_hash(&[], created_at_ms, RootHash::new(root_hash)).0;
        let commit_payload = encode_commit_payload(&[], created_at_ms, root_hash).unwrap();
        let commands = serde_json::json!([{
            "ref": "refs/heads/main",
            "old": null,
            "new": hex(&commit),
            "force": false,
        }]);

        // A blob whose bytes do not decode/normalize to its key is refused.
        let bad_blob = b"not a chunk".to_vec();
        let body = push_body(&commands, &[(RECORD_BLOB, blob_hash, bad_blob)]);
        let failure = parse_push_body(&body).err().unwrap();
        assert_eq!(failure.status, 422);
        assert_eq!(failure.error.code, "invalid_blob");

        // Missing a referenced tree node fails before anything is stored.
        let body = push_body(
            &commands,
            &[
                (RECORD_BLOB, blob_hash, blob_payload),
                (RECORD_COMMIT, commit, commit_payload),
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
        sqlx::query(
            "INSERT INTO commits (history_id, commit_hash, created_at_ms, root_hash)
             VALUES (?, ?, 1, ?)",
        )
        .bind(history.as_bytes().to_vec())
        .bind(commit.to_vec())
        .bind(hash(0xbb).to_vec())
        .execute(&pool)
        .await
        .unwrap();

        for sql in [
            "INSERT INTO root_tree (history_id, hash, node) VALUES (?, ?, ?)",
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
