//! Repository history endpoints: refs and commit lists (ADR-0041).
//!
//! `GET /v1/repos/:organization/:name/refs` advertises the repository's
//! branches and tags, and `GET .../commits?ref=` returns the history of one
//! revision, newest first. A revision is resolved with the same rules as the
//! local CLI: a 64-digit hex string is always a commit ID, a 4-63 digit hex
//! string is an abbreviated commit ID that a ref of the same spelling shadows
//! and that otherwise must match one stored commit, a ref name may be
//! qualified (`heads/main`, `tags/v1`) or bare, and a name that matches both
//! a branch and a tag is ambiguous instead of silently choosing one.
//!
//! Served commits are gated on reachability from the repository's own refs
//! (ADR-0050), so a fork never exposes commits that only another fork's refs
//! reach through the shared history.

use sekai_util::{CommitId, Ref, RefName, Revision, RevisionBase};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::{
    D1Database, D1Type, Request, Response, Result, RouteContext, console_error, console_log,
};

use super::{DB_BINDING, MAX_CLOSURE_COMMITS};
use crate::error::ApiError;
use crate::origin::AllowedOrigin;

/// The page size when the caller omits `limit`, and the largest accepted
/// page. The cap keeps one history response well below D1's row limits.
const DEFAULT_COMMIT_LIMIT: i32 = 100;
const MAX_COMMIT_LIMIT: i32 = 500;
/// Largest accepted `~<n>` ancestor step. Matches [`MAX_CLOSURE_COMMITS`] so
/// a single history read cannot walk an unbounded first-parent chain.
const MAX_ANCESTOR_STEPS: u32 = 100_000;
/// Longest ambiguous commit-prefix candidate list returned in one error. The
/// query fetches one extra row to detect truncation.
const MAX_AMBIGUOUS_COMMIT_CANDIDATES: usize = 16;

const SELECT_REPOSITORY: &str = "\
SELECT r.id, r.history_id
FROM repositories r
JOIN organizations o ON o.id = r.organization
WHERE o.name = ?1 AND r.name = ?2";

const SELECT_REFS: &str = "\
SELECT name, lower(hex(commit_hash)) AS commit_hex, created_at_ms
FROM refs
WHERE repository_id = ?1
ORDER BY name";

const SELECT_COMMIT: &str = "\
SELECT lower(hex(commit_hash)) AS commit_hex
FROM commits
WHERE history_id = ?1 AND commit_hash = ?2";

/// Reachable commits whose hex spelling starts with a prefix, in one query.
/// Hex prefixes are matched as a byte range so the `(history_id,
/// commit_hash)` primary key serves the lookup instead of scanning every
/// commit through `lower(hex(commit_hash)) LIKE ?`. `?5` caps the returned
/// candidates and `?6` bounds the reachability closure like the sync path.
const SELECT_REACHABLE_BY_PREFIX: &str = "\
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

const SELECT_REACHABLE_BY_PREFIX_FROM: &str = "\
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

const SELECT_REF_TARGET: &str = "\
SELECT lower(hex(commit_hash)) AS commit_hex
FROM refs
WHERE repository_id = ?1 AND commit_hash = ?2
LIMIT 1";

/// Whether `?3` is reachable by following parents from any of the
/// repository's own refs. The `CROSS JOIN` pins `reachable` as the outer loop
/// so each step seeks parents through the primary key, and `LIMIT 1` lets
/// SQLite stop the recursive walk as soon as the target is found. The inner
/// `LIMIT ?4` bounds the walk to the same commit cap as the sync closure; a
/// target past the cap is treated as unreachable (fail closed).
const SELECT_REACHABLE: &str = "\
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

/// Follow the first parent (the smallest parent hash) `?3` steps from `?1` in
/// one query. A step past a root yields no row.
const SELECT_ANCESTOR: &str = "\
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

/// The target commit followed by every ancestor, deduplicated by its nearest
/// distance. Walking by depth keeps a parent after its child even when a
/// skewed clock reads newer, matching the local history walk; a merge still
/// reports each reachable commit once.
///
/// The recursion stops at depth `limit - 1`: a commit at depth `d` has at
/// least `d` commits along its path above it, so it can never appear in the
/// first `limit` rows. `UNION` also collapses duplicate paths through merges
/// before the final `GROUP BY`.
const SELECT_COMMITS: &str = "\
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

/// The repository's immutable id and its shared history namespace.
#[derive(Deserialize)]
struct RepositoryRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    id: Uuid,
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    history_id: Uuid,
}

/// One advertised ref. `name` is the full Git refname, so the client can
/// distinguish a branch from a tag without another lookup.
#[derive(Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct RefRow {
    name: String,
    #[serde(rename(deserialize = "commit_hex"))]
    commit: String,
    created_at_ms: i64,
}

/// One commit in a history page.
#[derive(Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct CommitRow {
    id: String,
    created_at_ms: i64,
}

#[derive(Deserialize)]
struct CommitHashRow {
    #[serde(rename(deserialize = "commit_hex"))]
    commit: String,
}

#[derive(Debug)]
enum ResolveFailure {
    UnknownRef(String),
    AmbiguousRef {
        name: String,
        refs: Vec<String>,
    },
    UnknownCommit(String),
    UnknownCommitPrefix(String),
    AmbiguousCommit {
        prefix: String,
        candidates: Vec<String>,
        truncated: bool,
    },
    UnknownAncestor,
    AncestorTooFar,
    UnsupportedRevision,
    Storage(ApiError),
}

impl ResolveFailure {
    fn respond(self, raw: &str) -> Result<Response> {
        match self {
            Self::UnknownRef(name) => ApiError {
                code: "unknown_ref",
                message: format!("revision {raw:?} does not name a ref ({name})"),
            }
            .respond(404),
            Self::AmbiguousRef { name, refs } => ApiError {
                code: "ambiguous_ref",
                message: format!(
                    "revision {raw:?} is ambiguous: {name} matches {}",
                    refs.join(", ")
                ),
            }
            .respond(409),
            Self::UnknownCommit(commit) => ApiError {
                code: "unknown_commit",
                message: format!("commit {commit} does not exist in this repository"),
            }
            .respond(404),
            Self::UnknownCommitPrefix(prefix) => ApiError {
                code: "unknown_commit",
                message: format!(
                    "commit prefix {prefix} does not match any commit in this repository"
                ),
            }
            .respond(404),
            Self::AmbiguousCommit {
                prefix,
                candidates,
                truncated,
            } => ApiError {
                code: "ambiguous_commit",
                message: format!(
                    "revision {raw:?} is ambiguous: commit prefix {prefix} matches {}{}",
                    candidates.join(", "),
                    if truncated { ", …" } else { "" }
                ),
            }
            .respond(409),
            Self::UnknownAncestor => ApiError {
                code: "unknown_revision",
                message: format!("revision {raw:?} walks past a root commit"),
            }
            .respond(404),
            Self::AncestorTooFar => invalid_revision(format!(
                "revision {raw:?} exceeds the {MAX_ANCESTOR_STEPS}-step ancestor limit"
            ))
            .respond(422),
            Self::UnsupportedRevision => invalid_revision(format!(
                "revision {raw:?} cannot be resolved on a hosted repository"
            ))
            .respond(422),
            Self::Storage(error) => error.respond(500),
        }
    }
}

/// Storage operations the history handlers need, behind a small boundary so
/// revision resolution and SQL can be tested against native SQLite.
trait HistoryStore {
    async fn repository(
        &self,
        organization: &str,
        name: &str,
    ) -> std::result::Result<Option<RepositoryRow>, ApiError>;

    async fn refs(&self, repository_id: &Uuid) -> std::result::Result<Vec<RefRow>, ApiError>;

    async fn stored_commit(
        &self,
        history_id: &Uuid,
        commit: CommitId,
    ) -> std::result::Result<bool, ApiError>;

    async fn reachable_commits_with_prefix(
        &self,
        repository: &RepositoryRow,
        prefix: &str,
        limit: usize,
    ) -> std::result::Result<Vec<CommitId>, ApiError>;

    async fn ancestor(
        &self,
        history_id: &Uuid,
        commit: CommitId,
        steps: u32,
    ) -> std::result::Result<Option<CommitId>, ApiError>;

    async fn is_reachable(
        &self,
        repository: &RepositoryRow,
        commit: CommitId,
    ) -> std::result::Result<bool, ApiError>;

    async fn commits(
        &self,
        history_id: &Uuid,
        target: CommitId,
        limit: i32,
    ) -> std::result::Result<Vec<CommitRow>, ApiError>;
}

struct D1HistoryStore<'a> {
    db: &'a D1Database,
}

impl HistoryStore for D1HistoryStore<'_> {
    async fn repository(
        &self,
        organization: &str,
        name: &str,
    ) -> std::result::Result<Option<RepositoryRow>, ApiError> {
        self.db
            .prepare(SELECT_REPOSITORY)
            .bind_refs(&[D1Type::Text(organization), D1Type::Text(name)])
            .map_err(storage_error)?
            .first(None)
            .await
            .map_err(storage_error)
    }

    async fn refs(&self, repository_id: &Uuid) -> std::result::Result<Vec<RefRow>, ApiError> {
        self.db
            .prepare(SELECT_REFS)
            .bind_refs(&[D1Type::Blob(repository_id.as_bytes())])
            .map_err(storage_error)?
            .all()
            .await
            .map_err(storage_error)?
            .results::<RefRow>()
            .map_err(storage_error)
    }

    async fn stored_commit(
        &self,
        history_id: &Uuid,
        commit: CommitId,
    ) -> std::result::Result<bool, ApiError> {
        let row: Option<CommitHashRow> = self
            .db
            .prepare(SELECT_COMMIT)
            .bind_refs(&[D1Type::Blob(history_id.as_bytes()), D1Type::Blob(&commit.0)])
            .map_err(storage_error)?
            .first(None)
            .await
            .map_err(storage_error)?;
        Ok(row.is_some())
    }

    async fn reachable_commits_with_prefix(
        &self,
        repository: &RepositoryRow,
        prefix: &str,
        limit: usize,
    ) -> std::result::Result<Vec<CommitId>, ApiError> {
        let Some((low, high)) = prefix_range(prefix) else {
            return Err(storage_error(format!("invalid commit prefix {prefix:?}")));
        };
        let limit = i32::try_from(limit).map_err(storage_error)?;
        let closure_limit = i32::try_from(MAX_CLOSURE_COMMITS).map_err(storage_error)?;
        let rows: Vec<CommitHashRow> = if let Some(high) = high {
            self.db
                .prepare(SELECT_REACHABLE_BY_PREFIX)
                .bind_refs(&[
                    D1Type::Blob(repository.id.as_bytes()),
                    D1Type::Blob(repository.history_id.as_bytes()),
                    D1Type::Blob(&low),
                    D1Type::Blob(&high),
                    D1Type::Integer(limit),
                    D1Type::Integer(closure_limit),
                ])
                .map_err(storage_error)?
                .all()
                .await
                .map_err(storage_error)?
                .results::<CommitHashRow>()
                .map_err(storage_error)?
        } else {
            self.db
                .prepare(SELECT_REACHABLE_BY_PREFIX_FROM)
                .bind_refs(&[
                    D1Type::Blob(repository.id.as_bytes()),
                    D1Type::Blob(repository.history_id.as_bytes()),
                    D1Type::Blob(&low),
                    D1Type::Integer(limit),
                    D1Type::Integer(closure_limit),
                ])
                .map_err(storage_error)?
                .all()
                .await
                .map_err(storage_error)?
                .results::<CommitHashRow>()
                .map_err(storage_error)?
        };
        rows.iter()
            .map(|row| parse_stored_commit(&row.commit))
            .collect()
    }

    async fn ancestor(
        &self,
        history_id: &Uuid,
        commit: CommitId,
        steps: u32,
    ) -> std::result::Result<Option<CommitId>, ApiError> {
        if steps == 0 {
            return Ok(Some(commit));
        }
        if steps > MAX_ANCESTOR_STEPS {
            return Ok(None);
        }
        let Ok(steps) = i32::try_from(steps) else {
            return Ok(None);
        };
        let row: Option<CommitHashRow> = self
            .db
            .prepare(SELECT_ANCESTOR)
            .bind_refs(&[
                D1Type::Blob(&commit.0),
                D1Type::Blob(history_id.as_bytes()),
                D1Type::Integer(steps),
            ])
            .map_err(storage_error)?
            .first(None)
            .await
            .map_err(storage_error)?;
        row.map(|row| parse_stored_commit(&row.commit)).transpose()
    }

    async fn is_reachable(
        &self,
        repository: &RepositoryRow,
        commit: CommitId,
    ) -> std::result::Result<bool, ApiError> {
        let tip: Option<CommitHashRow> = self
            .db
            .prepare(SELECT_REF_TARGET)
            .bind_refs(&[
                D1Type::Blob(repository.id.as_bytes()),
                D1Type::Blob(&commit.0),
            ])
            .map_err(storage_error)?
            .first(None)
            .await
            .map_err(storage_error)?;
        if tip.is_some() {
            return Ok(true);
        }
        let closure_limit = i32::try_from(MAX_CLOSURE_COMMITS).map_err(storage_error)?;
        let reachable: Option<CommitHashRow> = self
            .db
            .prepare(SELECT_REACHABLE)
            .bind_refs(&[
                D1Type::Blob(repository.id.as_bytes()),
                D1Type::Blob(repository.history_id.as_bytes()),
                D1Type::Blob(&commit.0),
                D1Type::Integer(closure_limit),
            ])
            .map_err(storage_error)?
            .first(None)
            .await
            .map_err(storage_error)?;
        Ok(reachable.is_some())
    }

    async fn commits(
        &self,
        history_id: &Uuid,
        target: CommitId,
        limit: i32,
    ) -> std::result::Result<Vec<CommitRow>, ApiError> {
        self.db
            .prepare(SELECT_COMMITS)
            .bind_refs(&[
                D1Type::Blob(&target.0),
                D1Type::Blob(history_id.as_bytes()),
                D1Type::Integer(limit),
            ])
            .map_err(storage_error)?
            .all()
            .await
            .map_err(storage_error)?
            .results::<CommitRow>()
            .map_err(storage_error)
    }
}

/// `GET /v1/repos/:organization/:name/refs`: the repository's branches and
/// tags in refname order. A missing repository is a 404 rather than an empty
/// list, so the client can tell "no refs" from "no repository".
pub async fn refs(_: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(organization) = ctx.param("organization").cloned() else {
        return repository_not_found("", "").respond(404);
    };
    let Some(name) = ctx.param("name").cloned() else {
        return repository_not_found("", "").respond(404);
    };
    console_log!("GET /v1/repos/{organization}/{name}/refs");
    let store = D1HistoryStore { db: &db };
    let repository = match store.repository(&organization, &name).await {
        Ok(Some(repository)) => repository,
        Ok(None) => return repository_not_found(&organization, &name).respond(404),
        Err(err) => return err.respond(500),
    };
    match store.refs(&repository.id).await {
        Ok(refs) => json_no_cache(&refs),
        Err(err) => err.respond(500),
    }
}

/// `GET /v1/repos/:organization/:name/commits?ref=<revision>&limit=<n>`:
/// the target revision and its ancestors, newest first. `ref` accepts a
/// commit ID or a branch/tag name (short or fully qualified). `limit`
/// defaults to [`DEFAULT_COMMIT_LIMIT`] and may not exceed
/// [`MAX_COMMIT_LIMIT`].
pub async fn commits(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(organization) = ctx.param("organization").cloned() else {
        return repository_not_found("", "").respond(404);
    };
    let Some(name) = ctx.param("name").cloned() else {
        return repository_not_found("", "").respond(404);
    };

    let url = request.url()?;
    let query = match parse_commits_query(
        url.query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned())),
    ) {
        Ok(query) => query,
        Err(err) => return err.respond(422),
    };
    let raw = query.revision;
    console_log!(
        "GET /v1/repos/{organization}/{name}/commits: ref={raw:?} limit={}",
        query.limit
    );

    let revision = match Revision::parse(&raw) {
        Ok(revision) => revision,
        Err(err) => {
            return invalid_revision(format!("invalid revision {raw:?}: {err}")).respond(422);
        }
    };
    let store = D1HistoryStore { db: &db };
    let repository = match store.repository(&organization, &name).await {
        Ok(Some(repository)) => repository,
        Ok(None) => return repository_not_found(&organization, &name).respond(404),
        Err(err) => return err.respond(500),
    };
    let target = match resolve_revision(&store, &repository, &revision).await {
        Ok(commit) => commit,
        Err(failure) => return failure.respond(&raw),
    };
    match store
        .commits(&repository.history_id, target, query.limit)
        .await
    {
        Ok(commits) => json_no_cache(&commits),
        Err(err) => err.respond(500),
    }
}

#[derive(Debug)]
struct CommitsQuery {
    revision: String,
    limit: i32,
}

fn parse_commits_query(
    pairs: impl IntoIterator<Item = (String, String)>,
) -> std::result::Result<CommitsQuery, ApiError> {
    let mut raw_revision = None;
    let mut limit = DEFAULT_COMMIT_LIMIT;
    for (key, value) in pairs {
        match key.as_str() {
            "ref" => raw_revision = Some(value),
            "limit" => match value.parse::<i32>() {
                Ok(parsed) if (1..=MAX_COMMIT_LIMIT).contains(&parsed) => limit = parsed,
                _ => {
                    return Err(invalid_limit(format!(
                        "limit must be between 1 and {MAX_COMMIT_LIMIT}"
                    )));
                }
            },
            _ => {}
        }
    }
    let Some(revision) = raw_revision.filter(|raw| !raw.is_empty()) else {
        return Err(invalid_revision("ref is required".to_owned()));
    };
    Ok(CommitsQuery { revision, limit })
}

async fn resolve_revision<S: HistoryStore>(
    store: &S,
    repository: &RepositoryRow,
    revision: &Revision,
) -> std::result::Result<CommitId, ResolveFailure> {
    let steps = revision.ancestor();
    if steps > MAX_ANCESTOR_STEPS {
        return Err(ResolveFailure::AncestorTooFar);
    }
    let mut commit = match revision.base() {
        RevisionBase::Commit(id) => {
            let stored = store
                .stored_commit(&repository.history_id, *id)
                .await
                .map_err(ResolveFailure::Storage)?;
            if !stored {
                return Err(ResolveFailure::UnknownCommit(id.hex_string()));
            }
            if !store
                .is_reachable(repository, *id)
                .await
                .map_err(ResolveFailure::Storage)?
            {
                return Err(ResolveFailure::UnknownCommit(id.hex_string()));
            }
            *id
        }
        RevisionBase::ShortCommit(prefix) => {
            resolve_short_commit(store, repository, prefix).await?
        }
        RevisionBase::Name(name) => resolve_name(store, repository, name).await?,
        RevisionBase::Head => return Err(ResolveFailure::UnsupportedRevision),
    };

    if steps > 0 {
        commit = store
            .ancestor(&repository.history_id, commit, steps)
            .await
            .map_err(ResolveFailure::Storage)?
            .ok_or(ResolveFailure::UnknownAncestor)?;
    }
    Ok(commit)
}

/// Resolve an abbreviated commit ID as Git does: a ref spelled with the same
/// hex digits shadows the prefix, then the prefix must match one reachable
/// commit in this repository.
async fn resolve_short_commit<S: HistoryStore>(
    store: &S,
    repository: &RepositoryRow,
    prefix: &str,
) -> std::result::Result<CommitId, ResolveFailure> {
    if let Ok(name) = RefName::parse(prefix) {
        match resolve_name(store, repository, &name).await {
            Ok(commit) => return Ok(commit),
            Err(ResolveFailure::UnknownRef(_)) => {}
            Err(other) => return Err(other),
        }
    }
    let prefix = prefix.to_ascii_lowercase();
    let mut candidates = store
        .reachable_commits_with_prefix(repository, &prefix, MAX_AMBIGUOUS_COMMIT_CANDIDATES + 1)
        .await
        .map_err(ResolveFailure::Storage)?;
    let truncated = candidates.len() > MAX_AMBIGUOUS_COMMIT_CANDIDATES;
    candidates.truncate(MAX_AMBIGUOUS_COMMIT_CANDIDATES);
    match candidates.as_slice() {
        [] => Err(ResolveFailure::UnknownCommitPrefix(prefix)),
        [commit] => Ok(*commit),
        commits => Err(ResolveFailure::AmbiguousCommit {
            prefix,
            candidates: commits.iter().map(|commit| commit.hex_string()).collect(),
            truncated,
        }),
    }
}

async fn resolve_name<S: HistoryStore>(
    store: &S,
    repository: &RepositoryRow,
    name: &RefName,
) -> std::result::Result<CommitId, ResolveFailure> {
    let refs = store
        .refs(&repository.id)
        .await
        .map_err(ResolveFailure::Storage)?;
    resolve_ref_match(&refs, name)
}

fn resolve_ref_match(
    refs: &[RefRow],
    name: &RefName,
) -> std::result::Result<CommitId, ResolveFailure> {
    let candidates = ref_candidates(name);
    let matched: Vec<&RefRow> = refs
        .iter()
        .filter(|row| candidates.contains(&row.name))
        .collect();
    match matched.as_slice() {
        [] => Err(ResolveFailure::UnknownRef(name.to_string())),
        [row] => parse_commit(&row.commit),
        rows => Err(ResolveFailure::AmbiguousRef {
            name: name.to_string(),
            refs: rows.iter().map(|row| row.name.clone()).collect(),
        }),
    }
}

/// The refs a short or qualified name may mean, in Git's gitrevisions order.
/// The caller rejects more than one match instead of picking the first.
fn ref_candidates(name: &RefName) -> Vec<String> {
    let raw = name.as_str();
    let mut candidates = Vec::new();
    if let Ok(full) = Ref::from_full(raw) {
        candidates.push(full.full_name());
    }
    if let Ok(full) = Ref::from_full(&format!("refs/{raw}")) {
        candidates.push(full.full_name());
    }
    for candidate in [
        Ref::tag(name.clone()),
        Ref::branch(name.clone()),
        Ref::remote(name.clone()),
    ] {
        candidates.push(candidate.full_name());
    }
    candidates.sort();
    candidates.dedup();
    candidates
}

fn parse_commit(hex: &str) -> std::result::Result<CommitId, ResolveFailure> {
    parse_stored_commit(hex).map_err(ResolveFailure::Storage)
}

fn parse_stored_commit(hex: &str) -> std::result::Result<CommitId, ApiError> {
    CommitId::from_hex(hex.as_bytes())
        .map_err(|err| storage_error(format!("invalid stored commit: {err}")))
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// The inclusive lower and exclusive upper 32-byte bounds for commits whose
/// hex spelling starts with `prefix`. `None` for the upper bound means the
/// prefix ends in enough `f` nibbles that no larger bound fits in 32 bytes.
fn prefix_range(prefix: &str) -> Option<([u8; 32], Option<[u8; 32]>)> {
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

fn json_no_cache<T: Serialize>(value: &T) -> Result<Response> {
    let mut response = Response::from_json(value)?;
    response.headers_mut().set("cache-control", "no-cache")?;
    Ok(response)
}

fn repository_not_found(organization: &str, name: &str) -> ApiError {
    ApiError {
        code: "repository_not_found",
        message: format!("repository {organization}/{name} does not exist"),
    }
}

const fn invalid_revision(message: String) -> ApiError {
    ApiError {
        code: "invalid_revision",
        message,
    }
}

const fn invalid_limit(message: String) -> ApiError {
    ApiError {
        code: "invalid_limit",
        message,
    }
}

fn storage_error(err: impl std::fmt::Display) -> ApiError {
    console_error!("repository history storage failed: {err}");
    ApiError {
        code: "storage_error",
        message: "repository history storage failed".to_owned(),
    }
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

    fn hash_str(byte: u8) -> String {
        format!("{byte:02x}").repeat(32)
    }

    fn name(raw: &str) -> RefName {
        RefName::parse(raw).unwrap()
    }

    fn revision(raw: &str) -> Revision {
        Revision::parse(raw).unwrap()
    }

    fn query_pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    async fn seed_network(pool: &SqlitePool, repository_name: &str) -> (Uuid, Uuid, Uuid) {
        let organization = Uuid::now_v7();
        let history = Uuid::now_v7();
        let repository = Uuid::now_v7();
        test_support::seed_organization(pool, &organization, &format!("org-{repository_name}"))
            .await;
        test_support::seed_history(pool, &history).await;
        test_support::seed_repository(pool, &organization, &repository, &history, repository_name)
            .await;
        (organization, history, repository)
    }

    async fn seed_commit(pool: &SqlitePool, history: &Uuid, commit: &[u8], created_at_ms: i64) {
        let root = hash(0xee);
        sqlx::query("INSERT OR IGNORE INTO root_tree (history_id, hash, node) VALUES (?, ?, ?)")
            .bind(history.as_bytes().to_vec())
            .bind(root.clone())
            .bind(vec![0u8])
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO commits (history_id, commit_hash, created_at_ms, root_hash)
             VALUES (?, ?, ?, ?)",
        )
        .bind(history.as_bytes().to_vec())
        .bind(commit.to_vec())
        .bind(created_at_ms)
        .bind(root)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn seed_parent(pool: &SqlitePool, history: &Uuid, child: &[u8], parent: &[u8]) {
        sqlx::query(
            "INSERT INTO commit_parents (history_id, commit_hash, parent_hash) VALUES (?, ?, ?)",
        )
        .bind(history.as_bytes().to_vec())
        .bind(child.to_vec())
        .bind(parent.to_vec())
        .execute(pool)
        .await
        .unwrap();
    }

    async fn seed_ref(
        pool: &SqlitePool,
        repository: &Uuid,
        history: &Uuid,
        ref_name: &str,
        commit: &[u8],
    ) {
        sqlx::query(
            "INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
             VALUES (?, ?, ?, ?, 1)",
        )
        .bind(repository.as_bytes().to_vec())
        .bind(history.as_bytes().to_vec())
        .bind(ref_name)
        .bind(commit.to_vec())
        .execute(pool)
        .await
        .unwrap();
    }

    /// The same SQL-backed store over native SQLite, driving resolution
    /// through the real queries and migrations.
    struct SqlStore<'a> {
        pool: &'a SqlitePool,
    }

    impl HistoryStore for SqlStore<'_> {
        async fn repository(
            &self,
            organization: &str,
            name: &str,
        ) -> std::result::Result<Option<RepositoryRow>, ApiError> {
            let row = sqlx::query(SELECT_REPOSITORY)
                .bind(organization)
                .bind(name)
                .fetch_optional(self.pool)
                .await
                .unwrap();
            Ok(row.map(|row| {
                let id: Vec<u8> = row.try_get("id").unwrap();
                let history: Vec<u8> = row.try_get("history_id").unwrap();
                RepositoryRow {
                    id: Uuid::from_slice(&id).unwrap(),
                    history_id: Uuid::from_slice(&history).unwrap(),
                }
            }))
        }

        async fn refs(&self, repository_id: &Uuid) -> std::result::Result<Vec<RefRow>, ApiError> {
            let rows = sqlx::query(SELECT_REFS)
                .bind(repository_id.as_bytes().to_vec())
                .fetch_all(self.pool)
                .await
                .unwrap();
            Ok(rows
                .into_iter()
                .map(|row| RefRow {
                    name: row.try_get("name").unwrap(),
                    commit: row.try_get("commit_hex").unwrap(),
                    created_at_ms: row.try_get("created_at_ms").unwrap(),
                })
                .collect())
        }

        async fn stored_commit(
            &self,
            history_id: &Uuid,
            commit: CommitId,
        ) -> std::result::Result<bool, ApiError> {
            Ok(sqlx::query(SELECT_COMMIT)
                .bind(history_id.as_bytes().to_vec())
                .bind(commit.0.to_vec())
                .fetch_optional(self.pool)
                .await
                .unwrap()
                .is_some())
        }

        async fn reachable_commits_with_prefix(
            &self,
            repository: &RepositoryRow,
            prefix: &str,
            limit: usize,
        ) -> std::result::Result<Vec<CommitId>, ApiError> {
            let (low, high) = prefix_range(prefix).unwrap();
            let limit = i64::try_from(limit).unwrap();
            let closure_limit = i64::try_from(MAX_CLOSURE_COMMITS).unwrap();
            let rows = match high {
                Some(high) => sqlx::query(SELECT_REACHABLE_BY_PREFIX)
                    .bind(repository.id.as_bytes().to_vec())
                    .bind(repository.history_id.as_bytes().to_vec())
                    .bind(low.to_vec())
                    .bind(high.to_vec())
                    .bind(limit)
                    .bind(closure_limit)
                    .fetch_all(self.pool)
                    .await
                    .unwrap(),
                None => sqlx::query(SELECT_REACHABLE_BY_PREFIX_FROM)
                    .bind(repository.id.as_bytes().to_vec())
                    .bind(repository.history_id.as_bytes().to_vec())
                    .bind(low.to_vec())
                    .bind(limit)
                    .bind(closure_limit)
                    .fetch_all(self.pool)
                    .await
                    .unwrap(),
            };
            Ok(rows
                .into_iter()
                .map(|row| {
                    let hex: String = row.try_get("commit_hex").unwrap();
                    CommitId::from_hex(hex.as_bytes()).unwrap()
                })
                .collect())
        }

        async fn ancestor(
            &self,
            history_id: &Uuid,
            commit: CommitId,
            steps: u32,
        ) -> std::result::Result<Option<CommitId>, ApiError> {
            if steps == 0 {
                return Ok(Some(commit));
            }
            if steps > MAX_ANCESTOR_STEPS {
                return Ok(None);
            }
            let row = sqlx::query(SELECT_ANCESTOR)
                .bind(commit.0.to_vec())
                .bind(history_id.as_bytes().to_vec())
                .bind(i64::from(steps))
                .fetch_optional(self.pool)
                .await
                .unwrap();
            Ok(row.map(|row| {
                let hex: String = row.try_get("commit_hex").unwrap();
                CommitId::from_hex(hex.as_bytes()).unwrap()
            }))
        }

        async fn is_reachable(
            &self,
            repository: &RepositoryRow,
            commit: CommitId,
        ) -> std::result::Result<bool, ApiError> {
            let tip = sqlx::query(SELECT_REF_TARGET)
                .bind(repository.id.as_bytes().to_vec())
                .bind(commit.0.to_vec())
                .fetch_optional(self.pool)
                .await
                .unwrap();
            if tip.is_some() {
                return Ok(true);
            }
            let closure_limit = i64::try_from(MAX_CLOSURE_COMMITS).unwrap();
            Ok(sqlx::query(SELECT_REACHABLE)
                .bind(repository.id.as_bytes().to_vec())
                .bind(repository.history_id.as_bytes().to_vec())
                .bind(commit.0.to_vec())
                .bind(closure_limit)
                .fetch_optional(self.pool)
                .await
                .unwrap()
                .is_some())
        }

        async fn commits(
            &self,
            history_id: &Uuid,
            target: CommitId,
            limit: i32,
        ) -> std::result::Result<Vec<CommitRow>, ApiError> {
            let rows = sqlx::query(SELECT_COMMITS)
                .bind(target.0.to_vec())
                .bind(history_id.as_bytes().to_vec())
                .bind(i64::from(limit))
                .fetch_all(self.pool)
                .await
                .unwrap();
            Ok(rows
                .into_iter()
                .map(|row| CommitRow {
                    id: row.try_get("id").unwrap(),
                    created_at_ms: row.try_get("created_at_ms").unwrap(),
                })
                .collect())
        }
    }

    #[test]
    fn renders_refs_and_commits_for_the_site() {
        let ref_row = RefRow {
            name: "refs/heads/main".to_owned(),
            commit: "aa".repeat(32),
            created_at_ms: 1_700_000_000_000,
        };
        assert_eq!(
            serde_json::to_string(&ref_row).unwrap(),
            format!(
                r#"{{"name":"refs/heads/main","commit":"{}","createdAtMs":1700000000000}}"#,
                "aa".repeat(32)
            )
        );

        let commit = CommitRow {
            id: "bb".repeat(32),
            created_at_ms: 1_700_000_000_000,
        };
        assert_eq!(
            serde_json::to_string(&commit).unwrap(),
            format!(
                r#"{{"id":"{}","createdAtMs":1700000000000}}"#,
                "bb".repeat(32)
            )
        );
    }

    #[test]
    fn candidates_follow_gitrevisions_for_bare_and_qualified_names() {
        assert_eq!(
            ref_candidates(&name("main")),
            vec![
                "refs/heads/main".to_owned(),
                "refs/remotes/main".to_owned(),
                "refs/tags/main".to_owned(),
            ]
        );
        assert_eq!(
            ref_candidates(&name("heads/main")),
            vec![
                "refs/heads/heads/main".to_owned(),
                "refs/heads/main".to_owned(),
                "refs/remotes/heads/main".to_owned(),
                "refs/tags/heads/main".to_owned(),
            ]
        );
        assert_eq!(
            ref_candidates(&name("refs/tags/v1")),
            vec![
                "refs/heads/refs/tags/v1".to_owned(),
                "refs/remotes/refs/tags/v1".to_owned(),
                "refs/tags/refs/tags/v1".to_owned(),
                "refs/tags/v1".to_owned(),
            ]
        );
    }

    #[test]
    fn parses_commit_queries_and_rejects_bad_limits() {
        let query = parse_commits_query(query_pairs(&[("ref", "main")])).unwrap();
        assert_eq!(query.revision, "main");
        assert_eq!(query.limit, DEFAULT_COMMIT_LIMIT);

        let query = parse_commits_query(query_pairs(&[("ref", "main"), ("limit", "500")])).unwrap();
        assert_eq!(query.limit, 500);

        let query = parse_commits_query(query_pairs(&[
            ("ref", "first"),
            ("ref", "second"),
            ("limit", "1"),
        ]))
        .unwrap();
        assert_eq!(query.revision, "second");
        assert_eq!(query.limit, 1);

        for bad in ["0", "501", "-1", "many", ""] {
            let err =
                parse_commits_query(query_pairs(&[("ref", "main"), ("limit", bad)])).unwrap_err();
            assert_eq!(err.code, "invalid_limit", "limit {bad:?}");
            assert!(err.message.contains("between 1 and 500"));
        }
        for pairs in [
            query_pairs(&[]),
            query_pairs(&[("ref", "")]),
            query_pairs(&[("limit", "10")]),
        ] {
            let err = parse_commits_query(pairs).unwrap_err();
            assert_eq!(err.code, "invalid_revision");
        }
    }

    #[test]
    fn ref_matching_reports_unknown_unique_and_ambiguous_names() {
        let refs = vec![
            RefRow {
                name: "refs/heads/main".to_owned(),
                commit: hash_str(0xaa),
                created_at_ms: 1,
            },
            RefRow {
                name: "refs/tags/main".to_owned(),
                commit: hash_str(0xbb),
                created_at_ms: 1,
            },
        ];
        assert!(matches!(
            resolve_ref_match(&refs, &name("missing")),
            Err(ResolveFailure::UnknownRef(_))
        ));
        assert_eq!(
            resolve_ref_match(&refs[..1], &name("main"))
                .unwrap()
                .hex_string(),
            hash_str(0xaa)
        );
        match resolve_ref_match(&refs, &name("main")).unwrap_err() {
            ResolveFailure::AmbiguousRef { name, refs } => {
                assert_eq!(name, "main");
                assert_eq!(refs, ["refs/heads/main", "refs/tags/main"]);
            }
            other => panic!("expected ambiguous ref, got {other:?}"),
        }
    }

    #[test]
    fn prefix_ranges_cover_hex_nibbles() {
        let (low, high) = prefix_range("ab").unwrap();
        assert_eq!(low[0], 0xab);
        assert_eq!(high.unwrap()[0], 0xac);

        let (low, high) = prefix_range("abc").unwrap();
        assert_eq!(&low[..2], &[0xab, 0xc0]);
        assert_eq!(&high.unwrap()[..2], &[0xab, 0xd0]);

        let (low, high) = prefix_range("abf").unwrap();
        assert_eq!(&low[..2], &[0xab, 0xf0]);
        assert_eq!(&high.unwrap()[..2], &[0xac, 0x00]);

        let (low, high) = prefix_range(&"f".repeat(63)).unwrap();
        assert_eq!(&low[..31], &[0xff; 31]);
        assert_eq!(low[31], 0xf0);
        assert!(high.is_none());

        assert!(prefix_range("xyz").is_none());
        assert!(prefix_range("").is_none());
        assert!(prefix_range(&"a".repeat(64)).is_none());
    }

    #[tokio::test]
    async fn lists_refs_with_full_names_and_hex_commits() {
        let pool = test_support::pool().await;
        let (_, history, repository) = seed_network(&pool, "my-project").await;
        seed_commit(&pool, &history, &hash(0xaa), 1).await;
        seed_commit(&pool, &history, &hash(0xbb), 2).await;
        seed_ref(&pool, &repository, &history, "refs/tags/v1", &hash(0xaa)).await;
        seed_ref(&pool, &repository, &history, "refs/heads/main", &hash(0xbb)).await;

        let rows = sqlx::query(SELECT_REFS)
            .bind(repository.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        let names: Vec<String> = rows
            .iter()
            .map(|row| sqlx::Row::try_get(row, "name").unwrap())
            .collect();
        assert_eq!(names, ["refs/heads/main", "refs/tags/v1"]);
        let commit: String = sqlx::Row::try_get(&rows[1], "commit_hex").unwrap();
        assert_eq!(commit, "aa".repeat(32));
    }

    #[tokio::test]
    async fn lists_the_target_and_its_ancestors_newest_first() {
        let pool = test_support::pool().await;
        let (_, history, _) = seed_network(&pool, "my-project").await;
        // A skewed parent clock must not move the parent above its child.
        seed_commit(&pool, &history, &hash(0xaa), 200).await;
        seed_commit(&pool, &history, &hash(0xbb), 300).await;
        seed_commit(&pool, &history, &hash(0xcc), 100).await;
        seed_parent(&pool, &history, &hash(0xbb), &hash(0xaa)).await;
        seed_parent(&pool, &history, &hash(0xcc), &hash(0xbb)).await;

        let rows = sqlx::query(SELECT_COMMITS)
            .bind(hash(0xcc))
            .bind(history.as_bytes().to_vec())
            .bind(3_i64)
            .fetch_all(&pool)
            .await
            .unwrap();
        let ids: Vec<String> = rows
            .iter()
            .map(|row| sqlx::Row::try_get(row, "id").unwrap())
            .collect();
        assert_eq!(ids, ["cc".repeat(32), "bb".repeat(32), "aa".repeat(32)]);

        let limited = sqlx::query(SELECT_COMMITS)
            .bind(hash(0xcc))
            .bind(history.as_bytes().to_vec())
            .bind(1_i64)
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(limited.len(), 1);
        assert_eq!(
            sqlx::Row::try_get::<String, _>(&limited[0], "id").unwrap(),
            "cc".repeat(32)
        );

        // The depth bound stops before the root when only two rows fit.
        let two = sqlx::query(SELECT_COMMITS)
            .bind(hash(0xcc))
            .bind(history.as_bytes().to_vec())
            .bind(2_i64)
            .fetch_all(&pool)
            .await
            .unwrap();
        let ids: Vec<String> = two
            .iter()
            .map(|row| sqlx::Row::try_get(row, "id").unwrap())
            .collect();
        assert_eq!(ids, ["cc".repeat(32), "bb".repeat(32)]);
    }

    #[tokio::test]
    async fn a_shared_history_lists_the_same_commits_for_a_fork() {
        let pool = test_support::pool().await;
        let (_, history, _) = seed_network(&pool, "source").await;
        seed_commit(&pool, &history, &hash(0xaa), 100).await;
        seed_commit(&pool, &history, &hash(0xbb), 200).await;
        seed_parent(&pool, &history, &hash(0xbb), &hash(0xaa)).await;

        let rows = sqlx::query(SELECT_COMMITS)
            .bind(hash(0xbb))
            .bind(history.as_bytes().to_vec())
            .bind(10_i64)
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
    }

    #[tokio::test]
    async fn reads_a_commit_only_from_its_own_history() {
        let pool = test_support::pool().await;
        let (_, first, _) = seed_network(&pool, "first").await;
        let (_, second, _) = seed_network(&pool, "second").await;
        seed_commit(&pool, &first, &hash(0xaa), 1).await;
        seed_commit(&pool, &second, &hash(0xbb), 2).await;

        let found = sqlx::query(SELECT_COMMIT)
            .bind(first.as_bytes().to_vec())
            .bind(hash(0xaa))
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert!(found.is_some());
        let missing = sqlx::query(SELECT_COMMIT)
            .bind(first.as_bytes().to_vec())
            .bind(hash(0xbb))
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert!(missing.is_none());
    }

    #[tokio::test]
    async fn gates_full_commit_reads_on_reachability_from_own_refs() {
        let pool = test_support::pool().await;
        let (organization, history, source) = seed_network(&pool, "source").await;
        let fork = Uuid::now_v7();
        test_support::seed_repository(&pool, &organization, &fork, &history, "fork").await;
        seed_commit(&pool, &history, &hash(0xaa), 1).await;
        seed_commit(&pool, &history, &hash(0xbb), 2).await;
        seed_parent(&pool, &history, &hash(0xbb), &hash(0xaa)).await;
        seed_ref(&pool, &source, &history, "refs/heads/main", &hash(0xaa)).await;
        seed_ref(&pool, &fork, &history, "refs/heads/feature", &hash(0xbb)).await;

        let store = SqlStore { pool: &pool };
        let source = store
            .repository("org-source", "source")
            .await
            .unwrap()
            .unwrap();
        let fork = store
            .repository("org-source", "fork")
            .await
            .unwrap()
            .unwrap();
        let a = hash_str(0xaa);
        let b = hash_str(0xbb);

        assert!(
            matches!(resolve_revision(&store, &source, &revision(&b)).await, Err(ResolveFailure::UnknownCommit(id)) if id == b)
        );
        assert_eq!(
            resolve_revision(&store, &fork, &revision(&b))
                .await
                .unwrap()
                .hex_string(),
            b
        );
        assert_eq!(
            resolve_revision(&store, &source, &revision(&a))
                .await
                .unwrap()
                .hex_string(),
            a
        );
        assert!(matches!(
            resolve_revision(&store, &source, &revision("cccc")).await,
            Err(ResolveFailure::UnknownCommitPrefix(_))
        ));
        assert!(matches!(
            resolve_revision(&store, &source, &revision(&hash_str(0xcc))).await,
            Err(ResolveFailure::UnknownCommit(_))
        ));
    }

    #[tokio::test]
    async fn resolves_refs_ancestors_and_overshoot_errors() {
        let pool = test_support::pool().await;
        let (_, history, repository_id) = seed_network(&pool, "my-project").await;
        seed_commit(&pool, &history, &hash(0xaa), 1).await;
        seed_commit(&pool, &history, &hash(0xbb), 2).await;
        seed_commit(&pool, &history, &hash(0xcc), 3).await;
        seed_parent(&pool, &history, &hash(0xbb), &hash(0xaa)).await;
        seed_parent(&pool, &history, &hash(0xcc), &hash(0xbb)).await;
        seed_ref(
            &pool,
            &repository_id,
            &history,
            "refs/heads/main",
            &hash(0xcc),
        )
        .await;

        let store = SqlStore { pool: &pool };
        let repository = store
            .repository("org-my-project", "my-project")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            resolve_revision(&store, &repository, &revision("main"))
                .await
                .unwrap()
                .hex_string(),
            hash_str(0xcc)
        );
        assert_eq!(
            resolve_revision(&store, &repository, &revision("main~2"))
                .await
                .unwrap()
                .hex_string(),
            hash_str(0xaa)
        );
        assert!(matches!(
            resolve_revision(&store, &repository, &revision("main~3")).await,
            Err(ResolveFailure::UnknownAncestor)
        ));
        let too_far = format!("main~{}", MAX_ANCESTOR_STEPS + 1);
        assert!(matches!(
            resolve_revision(&store, &repository, &revision(&too_far)).await,
            Err(ResolveFailure::AncestorTooFar)
        ));
        assert!(matches!(
            resolve_revision(&store, &repository, &revision("missing")).await,
            Err(ResolveFailure::UnknownRef(_))
        ));

        seed_ref(
            &pool,
            &repository_id,
            &history,
            "refs/tags/main",
            &hash(0xaa),
        )
        .await;
        assert!(matches!(
            resolve_revision(&store, &repository, &revision("main")).await,
            Err(ResolveFailure::AmbiguousRef { .. })
        ));
        assert!(matches!(
            resolve_revision(&store, &repository, &revision("tags/main~1")).await,
            Err(ResolveFailure::UnknownAncestor)
        ));
    }

    #[tokio::test]
    async fn ancestor_steps_follow_the_smallest_parent_hash() {
        let pool = test_support::pool().await;
        let (_, history, repository_id) = seed_network(&pool, "my-project").await;
        seed_commit(&pool, &history, &hash(0xaa), 1).await;
        seed_commit(&pool, &history, &hash(0xbb), 2).await;
        seed_commit(&pool, &history, &hash(0xcc), 3).await;
        seed_parent(&pool, &history, &hash(0xcc), &hash(0xaa)).await;
        seed_parent(&pool, &history, &hash(0xcc), &hash(0xbb)).await;
        seed_ref(
            &pool,
            &repository_id,
            &history,
            "refs/heads/main",
            &hash(0xcc),
        )
        .await;

        let store = SqlStore { pool: &pool };
        let repository = store
            .repository("org-my-project", "my-project")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            resolve_revision(&store, &repository, &revision("main~1"))
                .await
                .unwrap()
                .hex_string(),
            hash_str(0xaa)
        );
        assert!(matches!(
            resolve_revision(&store, &repository, &revision("main~2")).await,
            Err(ResolveFailure::UnknownAncestor)
        ));
    }

    #[tokio::test]
    async fn resolves_abbreviated_commits_and_respects_ref_shadowing() {
        let pool = test_support::pool().await;
        let (_, history, repository_id) = seed_network(&pool, "my-project").await;
        seed_commit(&pool, &history, &hash(0xaa), 1).await;
        seed_commit(&pool, &history, &hash(0xbb), 2).await;
        seed_parent(&pool, &history, &hash(0xbb), &hash(0xaa)).await;
        seed_ref(
            &pool,
            &repository_id,
            &history,
            "refs/heads/main",
            &hash(0xbb),
        )
        .await;
        // A ref spelled like abbreviated hex shadows the commit prefix.
        seed_ref(
            &pool,
            &repository_id,
            &history,
            "refs/heads/aaaa",
            &hash(0xbb),
        )
        .await;

        let store = SqlStore { pool: &pool };
        let repository = store
            .repository("org-my-project", "my-project")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            resolve_revision(&store, &repository, &revision("bbbb"))
                .await
                .unwrap()
                .hex_string(),
            hash_str(0xbb)
        );
        assert_eq!(
            resolve_revision(&store, &repository, &revision("aaaa"))
                .await
                .unwrap()
                .hex_string(),
            hash_str(0xbb)
        );
        assert!(matches!(
            resolve_revision(&store, &repository, &revision("ffff")).await,
            Err(ResolveFailure::UnknownCommitPrefix(_))
        ));
        assert!(matches!(
            resolve_revision(&store, &repository, &revision("HEAD")).await,
            Err(ResolveFailure::UnsupportedRevision)
        ));
    }

    #[tokio::test]
    async fn short_commit_ambiguity_ignores_unreachable_commits() {
        let pool = test_support::pool().await;
        let (organization, history, source_id) = seed_network(&pool, "source").await;
        let fork_id = Uuid::now_v7();
        test_support::seed_repository(&pool, &organization, &fork_id, &history, "fork").await;
        let first = prefixed_hash(0x01);
        let second = prefixed_hash(0x02);
        let third = prefixed_hash(0x03);
        seed_commit(&pool, &history, &first, 1).await;
        seed_commit(&pool, &history, &second, 2).await;
        seed_commit(&pool, &history, &third, 3).await;
        seed_ref(&pool, &source_id, &history, "refs/heads/main", &first).await;
        seed_ref(&pool, &fork_id, &history, "refs/heads/main", &second).await;

        let store = SqlStore { pool: &pool };
        let source = store
            .repository("org-source", "source")
            .await
            .unwrap()
            .unwrap();
        let fork = store
            .repository("org-source", "fork")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            resolve_revision(&store, &source, &revision("1234"))
                .await
                .unwrap()
                .0,
            first.as_slice()
        );
        assert_eq!(
            resolve_revision(&store, &fork, &revision("1234"))
                .await
                .unwrap()
                .0,
            second.as_slice()
        );

        seed_ref(&pool, &source_id, &history, "refs/tags/other", &third).await;
        match resolve_revision(&store, &source, &revision("1234"))
            .await
            .unwrap_err()
        {
            ResolveFailure::AmbiguousCommit {
                prefix,
                candidates,
                truncated,
            } => {
                assert_eq!(prefix, "1234");
                assert!(!truncated);
                let mut expected = vec![hex_commit(&first), hex_commit(&third)];
                expected.sort();
                let mut candidates = candidates;
                candidates.sort();
                assert_eq!(candidates, expected);
            }
            other => panic!("expected ambiguous commit, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn prefix_lookups_use_the_commit_range_index() {
        let pool = test_support::pool().await;
        let (_, history, repository_id) = seed_network(&pool, "my-project").await;
        seed_commit(&pool, &history, &hash(0xaa), 1).await;
        seed_commit(&pool, &history, &hash(0xab), 2).await;
        seed_commit(&pool, &history, &hash(0xba), 3).await;
        seed_commit(&pool, &history, &hash(0xff), 4).await;
        seed_ref(
            &pool,
            &repository_id,
            &history,
            "refs/heads/aa",
            &hash(0xaa),
        )
        .await;
        seed_ref(
            &pool,
            &repository_id,
            &history,
            "refs/heads/ab",
            &hash(0xab),
        )
        .await;
        seed_ref(
            &pool,
            &repository_id,
            &history,
            "refs/heads/ba",
            &hash(0xba),
        )
        .await;

        let store = SqlStore { pool: &pool };
        let repository = store
            .repository("org-my-project", "my-project")
            .await
            .unwrap()
            .unwrap();
        let matches = store
            .reachable_commits_with_prefix(&repository, "aaaa", 10)
            .await
            .unwrap();
        assert_eq!(matches, vec![CommitId([0xaa; 32])]);
        let matches = store
            .reachable_commits_with_prefix(&repository, "aba", 10)
            .await
            .unwrap();
        assert_eq!(matches, vec![CommitId([0xab; 32])]);
        let matches = store
            .reachable_commits_with_prefix(&repository, "a", 10)
            .await
            .unwrap();
        assert_eq!(matches.len(), 2);
        // Only reachable commits are candidates, even in a shared history.
        let unreachable = store
            .reachable_commits_with_prefix(&repository, "ffff", 10)
            .await
            .unwrap();
        assert!(matches!(unreachable.as_slice(), []));

        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "EXPLAIN QUERY PLAN {SELECT_REACHABLE_BY_PREFIX}"
        )))
        .bind(repository_id.as_bytes().to_vec())
        .bind(history.as_bytes().to_vec())
        .bind(hash(0xaa))
        .bind(hash(0xab))
        .bind(10_i64)
        .bind(i64::try_from(MAX_CLOSURE_COMMITS).unwrap())
        .fetch_all(&pool)
        .await
        .unwrap();
        let plan: Vec<String> = rows
            .iter()
            .map(|row| row.get::<String, _>("detail"))
            .collect();
        assert!(
            plan.iter().any(|step| step.contains("SEARCH c USING")
                && (step.contains("INDEX") || step.contains("COVERING INDEX"))),
            "prefix lookup must use the commit index, got {plan:?}"
        );
    }

    #[tokio::test]
    async fn ambiguous_prefix_candidates_are_capped() {
        let pool = test_support::pool().await;
        let (_, history, repository_id) = seed_network(&pool, "my-project").await;
        let total = u8::try_from(MAX_AMBIGUOUS_COMMIT_CANDIDATES + 4).unwrap();
        for tail in 1..=total {
            seed_commit(&pool, &history, &prefixed_hash(tail), i64::from(tail)).await;
        }
        for tail in 2..=total {
            let child = prefixed_hash(tail);
            let parent = prefixed_hash(tail - 1);
            seed_parent(&pool, &history, &child, &parent).await;
        }
        seed_ref(
            &pool,
            &repository_id,
            &history,
            "refs/heads/main",
            &prefixed_hash(total),
        )
        .await;

        let store = SqlStore { pool: &pool };
        let repository = store
            .repository("org-my-project", "my-project")
            .await
            .unwrap()
            .unwrap();
        match resolve_revision(&store, &repository, &revision("1234"))
            .await
            .unwrap_err()
        {
            ResolveFailure::AmbiguousCommit {
                candidates,
                truncated,
                ..
            } => {
                assert!(truncated);
                assert_eq!(candidates.len(), MAX_AMBIGUOUS_COMMIT_CANDIDATES);
            }
            other => panic!("expected ambiguous commit, got {other:?}"),
        }
    }

    fn prefixed_hash(tail: u8) -> Vec<u8> {
        let mut hash = vec![tail; 32];
        hash[0] = 0x12;
        hash[1] = 0x34;
        hash
    }

    fn hex_commit(bytes: &[u8]) -> String {
        let array: [u8; 32] = bytes.try_into().unwrap();
        CommitId(array).hex_string()
    }
}
