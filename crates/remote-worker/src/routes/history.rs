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

use sekai_util::{CommitId, Ref, RefName, Revision, RevisionBase};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::{
    D1Database, D1Type, Request, Response, Result, RouteContext, console_error, console_log,
};

use super::DB_BINDING;
use crate::error::ApiError;
use crate::origin::AllowedOrigin;

/// The page size when the caller omits `limit`, and the largest accepted
/// page. The cap keeps one history response well below D1's row limits.
const DEFAULT_COMMIT_LIMIT: i32 = 100;
const MAX_COMMIT_LIMIT: i32 = 500;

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

const SELECT_COMMITS_BY_PREFIX: &str = "\
SELECT lower(hex(commit_hash)) AS commit_hex
FROM commits
WHERE history_id = ?1 AND lower(hex(commit_hash)) LIKE ?2
ORDER BY commit_hash";

const SELECT_FIRST_PARENT: &str = "\
SELECT lower(hex(parent_hash)) AS parent
FROM commit_parents
WHERE history_id = ?1 AND commit_hash = ?2
ORDER BY parent_hash
LIMIT 1";

/// The target commit followed by every ancestor, deduplicated by its nearest
/// distance. Walking by depth keeps a parent after its child even when a
/// skewed clock reads newer, matching the local history walk; a merge still
/// reports each reachable commit once.
const SELECT_COMMITS: &str = "\
WITH RECURSIVE ancestors(commit_hash, depth) AS (
    SELECT ?1, 0
    UNION ALL
    SELECT p.parent_hash, a.depth + 1
    FROM commit_parents p
    JOIN ancestors a ON p.commit_hash = a.commit_hash
    WHERE p.history_id = ?2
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

#[derive(Deserialize)]
struct ParentRow {
    parent: String,
}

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
    },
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
            Self::AmbiguousCommit { prefix, candidates } => ApiError {
                code: "ambiguous_commit",
                message: format!(
                    "revision {raw:?} is ambiguous: commit prefix {prefix} matches {}",
                    candidates.join(", ")
                ),
            }
            .respond(409),
            Self::UnsupportedRevision => invalid_revision(format!(
                "revision {raw:?} cannot be resolved on a hosted repository"
            ))
            .respond(422),
            Self::Storage(error) => error.respond(500),
        }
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
    let repository = match find_repository(&db, &organization, &name).await {
        Ok(Some(repository)) => repository,
        Ok(None) => return repository_not_found(&organization, &name).respond(404),
        Err(err) => return err.respond(500),
    };
    match list_refs(&db, &repository.id).await {
        Ok(refs) => Response::from_json(&refs),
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
    let mut raw_revision = None;
    let mut limit = DEFAULT_COMMIT_LIMIT;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "ref" => raw_revision = Some(value.into_owned()),
            "limit" => match value.parse::<i32>() {
                Ok(parsed) if (1..=MAX_COMMIT_LIMIT).contains(&parsed) => limit = parsed,
                _ => {
                    return invalid_revision(format!(
                        "limit must be between 1 and {MAX_COMMIT_LIMIT}"
                    ))
                    .respond(422);
                }
            },
            _ => {}
        }
    }
    let Some(raw) = raw_revision.filter(|raw| !raw.is_empty()) else {
        return invalid_revision("ref is required".to_owned()).respond(422);
    };
    console_log!("GET /v1/repos/{organization}/{name}/commits: ref={raw:?} limit={limit}");

    let revision = match Revision::parse(&raw) {
        Ok(revision) => revision,
        Err(err) => {
            return invalid_revision(format!("invalid revision {raw:?}: {err}")).respond(422);
        }
    };
    let repository = match find_repository(&db, &organization, &name).await {
        Ok(Some(repository)) => repository,
        Ok(None) => return repository_not_found(&organization, &name).respond(404),
        Err(err) => return err.respond(500),
    };
    let target = match resolve_revision(&db, &repository, &revision).await {
        Ok(commit) => commit,
        Err(failure) => return failure.respond(&raw),
    };
    match list_commits(&db, &repository.history_id, target, limit).await {
        Ok(commits) => Response::from_json(&commits),
        Err(err) => err.respond(500),
    }
}

/// Read one repository by address. The repository is public, so no session
/// is involved; the row exists only to scope the subsequent history reads.
async fn find_repository(
    db: &D1Database,
    organization: &str,
    name: &str,
) -> std::result::Result<Option<RepositoryRow>, ApiError> {
    db.prepare(SELECT_REPOSITORY)
        .bind_refs(&[D1Type::Text(organization), D1Type::Text(name)])
        .map_err(storage_error)?
        .first(None)
        .await
        .map_err(storage_error)
}

async fn list_refs(
    db: &D1Database,
    repository_id: &Uuid,
) -> std::result::Result<Vec<RefRow>, ApiError> {
    db.prepare(SELECT_REFS)
        .bind_refs(&[D1Type::Blob(repository_id.as_bytes())])
        .map_err(storage_error)?
        .all()
        .await
        .map_err(storage_error)?
        .results::<RefRow>()
        .map_err(storage_error)
}

async fn resolve_revision(
    db: &D1Database,
    repository: &RepositoryRow,
    revision: &Revision,
) -> std::result::Result<CommitId, ResolveFailure> {
    let mut commit = match revision.base() {
        RevisionBase::Commit(id) => {
            let stored = db
                .prepare(SELECT_COMMIT)
                .bind_refs(&[
                    D1Type::Blob(repository.history_id.as_bytes()),
                    D1Type::Blob(&id.0),
                ])
                .map_err(|err| ResolveFailure::Storage(storage_error(err)))?
                .first::<CommitHashRow>(None)
                .await
                .map_err(|err| ResolveFailure::Storage(storage_error(err)))?;
            match stored {
                Some(row) => parse_commit(&row.commit)?,
                None => return Err(ResolveFailure::UnknownCommit(id.hex_string())),
            }
        }
        RevisionBase::ShortCommit(prefix) => resolve_short_commit(db, repository, prefix).await?,
        RevisionBase::Name(name) => resolve_name(db, repository, name).await?,
        RevisionBase::Head => return Err(ResolveFailure::UnsupportedRevision),
    };

    for _ in 0..revision.ancestor() {
        let parent = db
            .prepare(SELECT_FIRST_PARENT)
            .bind_refs(&[
                D1Type::Blob(repository.history_id.as_bytes()),
                D1Type::Blob(&commit.0),
            ])
            .map_err(|err| ResolveFailure::Storage(storage_error(err)))?
            .first::<ParentRow>(None)
            .await
            .map_err(|err| ResolveFailure::Storage(storage_error(err)))?;
        let Some(parent) = parent else {
            return Err(ResolveFailure::UnknownCommit(commit.hex_string()));
        };
        commit = parse_commit(&parent.parent)?;
    }
    Ok(commit)
}

/// Resolve an abbreviated commit ID as Git does: a ref spelled with the same
/// hex digits shadows the prefix, then the prefix must match one stored
/// commit in this history.
async fn resolve_short_commit(
    db: &D1Database,
    repository: &RepositoryRow,
    prefix: &str,
) -> std::result::Result<CommitId, ResolveFailure> {
    if let Ok(name) = RefName::parse(prefix) {
        match resolve_name(db, repository, &name).await {
            Ok(commit) => return Ok(commit),
            Err(ResolveFailure::UnknownRef(_)) => {}
            Err(other) => return Err(other),
        }
    }
    let prefix = prefix.to_ascii_lowercase();
    let rows = db
        .prepare(SELECT_COMMITS_BY_PREFIX)
        .bind_refs(&[
            D1Type::Blob(repository.history_id.as_bytes()),
            D1Type::Text(&format!("{prefix}%")),
        ])
        .map_err(|err| ResolveFailure::Storage(storage_error(err)))?
        .all()
        .await
        .map_err(|err| ResolveFailure::Storage(storage_error(err)))?
        .results::<CommitHashRow>()
        .map_err(|err| ResolveFailure::Storage(storage_error(err)))?;
    match rows.as_slice() {
        [] => Err(ResolveFailure::UnknownCommitPrefix(prefix)),
        [row] => parse_commit(&row.commit),
        rows => Err(ResolveFailure::AmbiguousCommit {
            prefix,
            candidates: rows.iter().map(|row| row.commit.clone()).collect(),
        }),
    }
}

async fn resolve_name(
    db: &D1Database,
    repository: &RepositoryRow,
    name: &RefName,
) -> std::result::Result<CommitId, ResolveFailure> {
    let refs = list_refs(db, &repository.id)
        .await
        .map_err(ResolveFailure::Storage)?;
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
    CommitId::from_hex(hex.as_bytes()).map_err(|err| {
        ResolveFailure::Storage(storage_error(format!("invalid stored commit: {err}")))
    })
}

async fn list_commits(
    db: &D1Database,
    history_id: &Uuid,
    target: CommitId,
    limit: i32,
) -> std::result::Result<Vec<CommitRow>, ApiError> {
    db.prepare(SELECT_COMMITS)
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
    use sqlx::sqlite::SqlitePool;

    fn hash(byte: u8) -> Vec<u8> {
        vec![byte; 32]
    }

    fn name(raw: &str) -> RefName {
        RefName::parse(raw).unwrap()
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
}
