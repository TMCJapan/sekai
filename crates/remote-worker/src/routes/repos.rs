//! Repository endpoints under `/v1/repos` (ADR-0041, ADR-0042, ADR-0043).
//!
//! Creation validates the address and records it in the D1 repository
//! registry bound as `DB` (ADR-0044). Every repository gets an immutable
//! UUID v7 primary key, stored as a 16-byte BLOB and kept internal, so a
//! future rename or transfer can change the `organization/name` address
//! without changing its identity. Each repository is also born into a
//! history: the content-addressed commit namespace a fork reuses instead of
//! copying objects (ADR-0050), keyed by its own internal UUID v7. The owning
//! organization is also keyed by its immutable id, while the wire keeps its
//! name: the signed-in user must belong to the organization before a
//! repository can be created in it.
//! Re-creating an existing repository is idempotent and reports
//! `created: false`; listing reads the registry in address order. The
//! repository detail also carries its star count and whether the caller
//! starred it, and a signed-in user can toggle one star per repository
//! (`POST`/`DELETE /star`). The public stargazer listing exposes the
//! display names and avatars of the accounts behind those stars.

use sekai_util::RepoName;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::{
    D1Database, D1Type, Env, Request, Response, Result, RouteContext, console_error, console_log,
};

use super::DB_BINDING;
use super::auth;
use super::dimension_sizes::{DimensionSize, SnapshotRoot, repository_dimensions, snapshot_totals};
use super::viewer_json;
use crate::error::ApiError;
use crate::origin::{self, AllowedOrigin};

/// A fresh repository is born into a fresh history (its fork network's shared
/// object namespace). The insert is skipped when the address already exists,
/// so an idempotent re-create neither orphans a history nor re-identifies the
/// stored one. It runs before the repository insert so the history foreign key
/// resolves; a fork instead reuses its source's history id (ADR-0050).
const INSERT_HISTORY: &str = "\
INSERT INTO histories (id)
SELECT ?1
WHERE NOT EXISTS (SELECT 1 FROM repositories WHERE organization = ?2 AND name = ?3)";

/// A returned row means this call inserted the repository; a conflict
/// returns none, which keeps the stored record - and its internal id and
/// history - untouched.
const INSERT_REPO: &str = "\
INSERT INTO repositories (id, organization, history_id, name, description)
VALUES (?1, ?2, ?3, ?4, ?5)
ON CONFLICT (organization, name) DO NOTHING
RETURNING id";

const SELECT_REPO: &str = "\
SELECT o.name AS organization, r.name, r.description
FROM repositories r
JOIN organizations o ON o.id = r.organization
WHERE r.organization = ?1 AND r.name = ?2";

const SELECT_REPOS: &str = "\
SELECT o.name AS organization, r.name, r.description,
       r.history_id, rt.hash AS root_hash, rt.node AS root_node
FROM repositories r
JOIN organizations o ON o.id = r.organization
LEFT JOIN refs f ON f.repository_id = r.id AND f.name = 'refs/heads/main'
LEFT JOIN commits c
       ON c.history_id = f.history_id AND c.commit_hash = f.commit_hash
LEFT JOIN root_tree rt
       ON rt.history_id = c.history_id AND rt.hash = c.root_hash
ORDER BY o.name, r.name";

const SELECT_REPOS_BY_ORGANIZATION: &str = "\
SELECT o.name AS organization, r.name, r.description,
       r.history_id, rt.hash AS root_hash, rt.node AS root_node
FROM repositories r
JOIN organizations o ON o.id = r.organization
LEFT JOIN refs f ON f.repository_id = r.id AND f.name = 'refs/heads/main'
LEFT JOIN commits c
       ON c.history_id = f.history_id AND c.commit_hash = f.commit_hash
LEFT JOIN root_tree rt
       ON rt.history_id = c.history_id AND rt.hash = c.root_hash
WHERE o.name = ?1
ORDER BY o.name, r.name";

/// One repository with its star count and whether `?3` (the caller, or NULL
/// when anonymous) starred it. One prepared statement serves both the public
/// detail and the toggle, and `EXISTS` against a NULL user id is simply false.
/// The star count is the trigger-maintained `repository_metadata` column
/// (ADR-0055).
const SELECT_REPO_DETAIL: &str = "\
SELECT o.name AS organization, r.name, r.description,
       COALESCE(m.star_counts, 0) AS star_count,
       EXISTS (SELECT 1
               FROM repository_stars s
               WHERE s.repository_id = r.id AND s.user_id = ?3) AS starred
FROM repositories r
JOIN organizations o ON o.id = r.organization
LEFT JOIN repository_metadata m ON m.repository_id = r.id
WHERE o.name = ?1 AND r.name = ?2";

/// Star the repository addressed by (?1, ?2) for user ?3. The id is resolved
/// by address inside the statement, so a missing repository inserts nothing
/// and the paired detail read answers 404. The (repository, user) primary key
/// makes a repeat call idempotent: the conflict leaves the original row - and
/// its timestamp - intact.
const INSERT_STAR: &str = "\
INSERT INTO repository_stars (repository_id, user_id)
SELECT r.id, ?3
FROM repositories r
JOIN organizations o ON o.id = r.organization
WHERE o.name = ?1 AND r.name = ?2
ON CONFLICT (repository_id, user_id) DO NOTHING";

/// Remove user ?3's star from the repository addressed by (?1, ?2). A missing
/// repository or an absent star deletes nothing, so either way the call is a
/// successful no-op.
const DELETE_STAR: &str = "\
DELETE FROM repository_stars
WHERE user_id = ?3
  AND repository_id = (SELECT r.id
                       FROM repositories r
                       JOIN organizations o ON o.id = r.organization
                       WHERE o.name = ?1 AND r.name = ?2)";

/// Public profiles of the accounts that starred the repository addressed by
/// (?1, ?2), in display-name order like the public organization member
/// listing. The account id is the public profile address; provider details
/// stay private.
const SELECT_STARGAZERS: &str = "\
SELECT u.id AS user_id, u.display_name, u.avatar_url
FROM repository_stars s
JOIN users u ON u.id = s.user_id
JOIN repositories r ON r.id = s.repository_id
JOIN organizations o ON o.id = r.organization
WHERE o.name = ?1 AND r.name = ?2
ORDER BY u.display_name, u.id";

/// Resolve an organization the user belongs to by its wire name.
const SELECT_MEMBER_ORGANIZATION: &str = "\
SELECT o.id
FROM organizations o
JOIN organization_members m ON m.organization_id = o.id
WHERE o.name = ?1 AND m.user_id = ?2";

const SELECT_ORGANIZATION: &str = "SELECT id FROM organizations WHERE name = ?1";

/// Longest accepted repository description, in bytes. The cap keeps the
/// stored row far below D1's per-row and per-statement limits.
const MAX_DESCRIPTION_BYTES: usize = 1024;

/// `POST /v1/repos` request body (ADR-0042). The description is optional,
/// capped at [`MAX_DESCRIPTION_BYTES`], and an absent one reads as `None`.
#[derive(Deserialize)]
struct CreateRepo {
    organization: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
}

/// The repository record a successful creation reports. The immutable
/// id stays internal and never appears on the wire.
#[derive(Serialize)]
struct RepoRecord {
    organization: String,
    name: String,
    description: Option<String>,
    created: bool,
}

/// A row of the `repositories` table joined with its organization, which is
/// also the wire shape of one repository in a `GET /v1/repos` listing
/// (ADR-0043, ADR-0059). `size_bytes` is the active main snapshot's total
/// stored payload bytes.
#[derive(Deserialize, Serialize)]
struct RepoRow {
    organization: String,
    name: String,
    description: Option<String>,
    #[serde(default, rename = "sizeBytes")]
    size_bytes: u64,
}

/// One listing row with its active main root, before dimension sizes are
/// resolved. Root columns are NULL for a repository without main commits.
#[derive(Deserialize)]
struct RepoListRow {
    organization: String,
    name: String,
    description: Option<String>,
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    history_id: Uuid,
    root_hash: Option<Vec<u8>>,
    root_node: Option<Vec<u8>>,
}

/// The UUID a conditional insert or lookup reports through `id`.
#[derive(Deserialize)]
struct IdRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    id: Uuid,
}

/// One repository with the viewer's star state, as read by
/// [`SELECT_REPO_DETAIL`]. D1 reports `starred` as 0/1, so the row keeps the
/// integer and the wire type converts it. The internal id stays off the wire
/// and is resolved by address inside the star writes, so the row omits it.
#[derive(Deserialize)]
struct RepoDetailRow {
    organization: String,
    name: String,
    description: Option<String>,
    star_count: i64,
    starred: i64,
}

/// `GET /v1/repos/:organization/:name`; the internal id stays off the wire.
#[derive(Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct RepoDetail {
    organization: String,
    name: String,
    description: Option<String>,
    star_count: i64,
    starred: bool,
    dimensions: Vec<DimensionSize>,
}

impl From<RepoDetailRow> for RepoDetail {
    fn from(row: RepoDetailRow) -> Self {
        Self {
            organization: row.organization,
            name: row.name,
            description: row.description,
            star_count: row.star_count,
            starred: row.starred != 0,
            dimensions: Vec::new(),
        }
    }
}

/// The state a star toggle reports back, so the button updates its count
/// without a second read. Both fields come from the post-write detail read,
/// so they are authoritative even under concurrent toggles.
#[derive(Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct StarState {
    starred: bool,
    star_count: i64,
}

/// One public stargazer profile, as shown on the stargazers page. `user_id`
/// is the account's public profile address.
#[derive(Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct StargazerRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    user_id: Uuid,
    display_name: String,
    avatar_url: Option<String>,
}

/// Whether the signed-in user may create repositories in an organization.
enum OrganizationAccess {
    Member(Uuid),
    NotMember,
    Missing,
}

/// List hosted repositories, optionally filtered by `?organization=`.
/// Records are returned in address order.
pub async fn list(req: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let organization = req
        .url()?
        .query_pairs()
        .find_map(|(key, value)| (key == "organization").then(|| value.into_owned()));
    console_log!("GET /v1/repos: organization={organization:?}");
    let repositories = match list_repos(&ctx.env, organization.as_deref()).await {
        Ok(repositories) => repositories,
        Err(err) => return err.respond(500),
    };
    Response::from_json(&repositories)
}

async fn list_repos(
    env: &Env,
    organization: Option<&str>,
) -> std::result::Result<Vec<RepoRow>, ApiError> {
    let db = env.d1(DB_BINDING).map_err(storage_error)?;
    let query = match organization {
        Some(_) => SELECT_REPOS_BY_ORGANIZATION,
        None => SELECT_REPOS,
    };
    let statement = db.prepare(query);
    let statement = match organization {
        Some(organization) => statement
            .bind_refs(&[D1Type::Text(organization)])
            .map_err(storage_error)?,
        None => statement,
    };
    let rows: Vec<RepoListRow> = statement
        .all()
        .await
        .map_err(storage_error)?
        .results()
        .map_err(storage_error)?;
    let mut snapshots = Vec::new();
    let mut listed = Vec::with_capacity(rows.len());
    for row in rows {
        let snapshot = match (row.root_hash, row.root_node) {
            (Some(hash), Some(node)) => {
                let index = snapshots.len();
                snapshots.push(SnapshotRoot {
                    history_id: row.history_id,
                    hash,
                    node,
                });
                Some(index)
            }
            _ => None,
        };
        listed.push((row.organization, row.name, row.description, snapshot));
    }
    let totals = snapshot_totals(&db, &snapshots).await?;
    listed
        .into_iter()
        .map(|(organization, name, description, snapshot)| {
            let size_bytes = match snapshot {
                Some(index) => *totals.get(index).ok_or_else(|| {
                    storage_error("snapshot totals missing for listed repository")
                })?,
                None => 0,
            };
            Ok(RepoRow {
                organization,
                name,
                description,
                size_bytes,
            })
        })
        .collect()
}

/// `GET /v1/repos/:organization/:name`: public repository detail. A
/// signed-in viewer also learns whether they starred it, so the page renders
/// the toggle from this one response.
pub async fn detail(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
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
    let user_id = auth::current_user_id(&request, &ctx.env, &db).await?;
    console_log!("GET /v1/repos/{organization}/{name}: user={user_id:?}");
    match find_repository(&db, &organization, &name, user_id.as_ref()).await {
        Ok(Some(repository)) => {
            let dimensions = match repository_dimensions(&db, &organization, &name).await {
                Ok(dimensions) => dimensions,
                Err(err) => return err.respond(500),
            };
            let detail = RepoDetail {
                dimensions,
                ..RepoDetail::from(repository)
            };
            viewer_json(&detail)
        }
        Ok(None) => repository_not_found(&organization, &name).respond(404),
        Err(err) => err.respond(500),
    }
}

/// Read one repository by address. `user_id` only selects the `starred`
/// flag; the row itself is public either way.
async fn find_repository(
    db: &D1Database,
    organization: &str,
    name: &str,
    user_id: Option<&Uuid>,
) -> std::result::Result<Option<RepoDetailRow>, ApiError> {
    db.prepare(SELECT_REPO_DETAIL)
        .bind_refs(&[
            D1Type::Text(organization),
            D1Type::Text(name),
            user_id.map_or(D1Type::Null, |id| D1Type::Blob(id.as_bytes())),
        ])
        .map_err(storage_error)?
        .first(None)
        .await
        .map_err(storage_error)
}

/// `GET /v1/repos/:organization/:name/stargazers`: public profiles of the
/// accounts that starred the repository, in display-name order. The
/// repository is resolved first so an empty list stays a valid answer only
/// for an existing repository.
pub async fn stargazers(_: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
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
    console_log!("GET /v1/repos/{organization}/{name}/stargazers");
    match find_repository(&db, &organization, &name, None).await {
        Ok(Some(_)) => {}
        Ok(None) => return repository_not_found(&organization, &name).respond(404),
        Err(err) => return err.respond(500),
    }
    match list_stargazers(&db, &organization, &name).await {
        Ok(stargazers) => Response::from_json(&stargazers),
        Err(err) => err.respond(500),
    }
}

/// Read the public stargazer profiles by repository address. The existence
/// check in [`stargazers`] keeps a missing repository and one without stars
/// apart.
async fn list_stargazers(
    db: &D1Database,
    organization: &str,
    name: &str,
) -> std::result::Result<Vec<StargazerRow>, ApiError> {
    db.prepare(SELECT_STARGAZERS)
        .bind_refs(&[D1Type::Text(organization), D1Type::Text(name)])
        .map_err(storage_error)?
        .all()
        .await
        .map_err(storage_error)?
        .results::<StargazerRow>()
        .map_err(storage_error)
}

/// `POST /v1/repos/:organization/:name/star`: star the repository. The
/// database primary key makes a repeat call idempotent.
pub async fn star(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    set_star(request, ctx, true).await
}

/// `DELETE /v1/repos/:organization/:name/star`: remove the caller's star.
/// Removing an absent star is a successful no-op.
pub async fn unstar(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    set_star(request, ctx, false).await
}

async fn set_star(
    request: Request,
    ctx: RouteContext<AllowedOrigin>,
    starred: bool,
) -> Result<Response> {
    if !origin::csrf_allows(&request, &ctx.data)? {
        return ApiError::invalid_origin().respond(403);
    }
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(user_id) = auth::current_user_id(&request, &ctx.env, &db).await? else {
        return unauthorized().respond(401);
    };
    let Some(organization) = ctx.param("organization").cloned() else {
        return repository_not_found("", "").respond(404);
    };
    let Some(name) = ctx.param("name").cloned() else {
        return repository_not_found("", "").respond(404);
    };
    console_log!("star {organization}/{name}: user={user_id} starred={starred}");

    match toggle_star(&db, &organization, &name, &user_id, starred).await {
        Ok(Some(state)) => Response::from_json(&state),
        Ok(None) => repository_not_found(&organization, &name).respond(404),
        Err(err) => err.respond(500),
    }
}

/// Run the star write and the authoritative detail read in one D1 batch (an
/// implicit write transaction), so the response reports the post-write state
/// and a failed read can never leave a committed write behind a 500. Both
/// statements bind the same address plus the caller; the write resolves the
/// repository id by address, so a missing repository writes nothing and the
/// empty detail read yields `None` (the handler's 404).
async fn toggle_star(
    db: &D1Database,
    organization: &str,
    name: &str,
    user_id: &Uuid,
    starred: bool,
) -> std::result::Result<Option<StarState>, ApiError> {
    let binds = [
        D1Type::Text(organization),
        D1Type::Text(name),
        D1Type::Blob(user_id.as_bytes()),
    ];
    let write = db
        .prepare(if starred { INSERT_STAR } else { DELETE_STAR })
        .bind_refs(&binds)
        .map_err(storage_error)?;
    let select = db
        .prepare(SELECT_REPO_DETAIL)
        .bind_refs(&binds)
        .map_err(storage_error)?;
    let results = db.batch(vec![write, select]).await.map_err(storage_error)?;
    let [_written, selected] =
        <[worker::D1Result; 2]>::try_from(results).map_err(|_| storage_failure())?;
    let row = selected
        .results::<RepoDetailRow>()
        .map_err(storage_error)?
        .into_iter()
        .next();
    Ok(row.map(|row| StarState {
        starred: row.starred != 0,
        star_count: row.star_count,
    }))
}

/// Create a repository. The explicit init is idempotent (ADR-0026): a
/// second request leaves the stored record intact and reports
/// `created: false`. The caller must be signed in and belong to the
/// organization that owns the address.
pub async fn create(mut req: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    if !origin::csrf_allows(&req, &ctx.data)? {
        return ApiError::invalid_origin().respond(403);
    }
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(user_id) = auth::current_user_id(&req, &ctx.env, &db).await? else {
        return unauthorized().respond(401);
    };
    let body: CreateRepo = match req.json().await {
        Ok(body) => body,
        Err(err) => {
            return ApiError {
                code: "bad_request",
                message: format!("invalid JSON body: {err}"),
            }
            .respond(400);
        }
    };
    let (organization, name) = match validate_names(&body.organization, &body.name) {
        Ok(names) => names,
        Err(err) => return err.respond(422),
    };
    let description = body.description.as_deref();
    if let Err(err) = validate_description(description) {
        return err.respond(422);
    }
    console_log!(
        "POST /v1/repos: user={user_id} organization={:?} name={:?} description={:?}",
        body.organization,
        body.name,
        body.description
    );

    let organization_id = match lookup_organization(&db, &organization, &user_id).await {
        Ok(OrganizationAccess::Member(id)) => id,
        Ok(OrganizationAccess::NotMember) => {
            return ApiError {
                code: "not_organization_member",
                message: format!(
                    "you are not a member of organization {:?}",
                    organization.as_str()
                ),
            }
            .respond(403);
        }
        Ok(OrganizationAccess::Missing) => {
            return ApiError {
                code: "organization_not_found",
                message: format!("organization {:?} does not exist", organization.as_str()),
            }
            .respond(404);
        }
        Err(err) => return err.respond(500),
    };

    let record = match record_repo(&db, &organization_id, &name, description).await {
        Ok(record) => record,
        Err(err) => return err.respond(500),
    };
    Ok(Response::from_json(&record)?.with_status(201))
}

/// Resolve the organization by name and check that the user belongs to it.
/// A missing organization and a non-member are kept apart so the form can
/// refresh its selector instead of retrying a forbidden write.
async fn lookup_organization(
    db: &D1Database,
    organization: &RepoName,
    user_id: &Uuid,
) -> std::result::Result<OrganizationAccess, ApiError> {
    let member: Option<IdRow> = db
        .prepare(SELECT_MEMBER_ORGANIZATION)
        .bind_refs(&[
            D1Type::Text(organization.as_str()),
            D1Type::Blob(user_id.as_bytes()),
        ])
        .map_err(storage_error)?
        .first(None)
        .await
        .map_err(storage_error)?;
    if let Some(row) = member {
        return Ok(OrganizationAccess::Member(row.id));
    }

    let organization: Option<IdRow> = db
        .prepare(SELECT_ORGANIZATION)
        .bind_refs(&[D1Type::Text(organization.as_str())])
        .map_err(storage_error)?
        .first(None)
        .await
        .map_err(storage_error)?;
    Ok(if organization.is_some() {
        OrganizationAccess::NotMember
    } else {
        OrganizationAccess::Missing
    })
}

/// Insert the repository and read the stored record back in one batch.
/// The insert reports a row only when it created the repository, so an
/// existing address returns its original row instead. A fresh repository
/// also gets a fresh history; the conditional history insert is a no-op on
/// re-create, leaving the stored history id intact.
async fn record_repo(
    db: &D1Database,
    organization_id: &Uuid,
    name: &RepoName,
    description: Option<&str>,
) -> std::result::Result<RepoRecord, ApiError> {
    let id = new_repository_id();
    let history_id = new_history_id();
    let insert_history = db
        .prepare(INSERT_HISTORY)
        .bind_refs(&[
            D1Type::Blob(history_id.as_bytes()),
            D1Type::Blob(organization_id.as_bytes()),
            D1Type::Text(name.as_str()),
        ])
        .map_err(storage_error)?;
    let insert = db
        .prepare(INSERT_REPO)
        .bind_refs(&[
            D1Type::Blob(id.as_bytes()),
            D1Type::Blob(organization_id.as_bytes()),
            D1Type::Blob(history_id.as_bytes()),
            D1Type::Text(name.as_str()),
            description.map_or(D1Type::Null, D1Type::Text),
        ])
        .map_err(storage_error)?;
    let select = db
        .prepare(SELECT_REPO)
        .bind_refs(&[
            D1Type::Blob(organization_id.as_bytes()),
            D1Type::Text(name.as_str()),
        ])
        .map_err(storage_error)?;
    let results = db
        .batch(vec![insert_history, insert, select])
        .await
        .map_err(storage_error)?;
    let [_history, inserted, selected] =
        <[worker::D1Result; 3]>::try_from(results).map_err(|_| storage_failure())?;

    let created = inserted
        .results::<IdRow>()
        .map_err(storage_error)?
        .into_iter()
        .any(|row| row.id == id);
    let row = selected
        .results::<RepoRow>()
        .map_err(storage_error)?
        .into_iter()
        .next()
        .ok_or_else(storage_failure)?;
    Ok(RepoRecord {
        organization: row.organization,
        name: row.name,
        description: row.description,
        created,
    })
}

/// Generate the repository's immutable identity. UUID v7 embeds the
/// current time, so ids sort roughly by creation time while random
/// payload bits keep them unique without database coordination. The id
/// is an internal key only; no response exposes it.
fn new_repository_id() -> Uuid {
    Uuid::now_v7()
}

/// Generate the history's immutable identity. Like the repository id it is an
/// internal UUID v7; a fork reuses its source's history id instead of minting
/// one, so the network shares a single commit namespace (ADR-0050).
fn new_history_id() -> Uuid {
    Uuid::now_v7()
}

fn unauthorized() -> ApiError {
    ApiError {
        code: "unauthorized",
        message: "sign-in is required".to_owned(),
    }
}

fn repository_not_found(organization: &str, name: &str) -> ApiError {
    ApiError {
        code: "repository_not_found",
        message: format!("repository {organization}/{name} does not exist"),
    }
}

fn storage_error(err: impl std::fmt::Display) -> ApiError {
    console_error!("repository storage failed: {err}");
    ApiError {
        code: "storage_error",
        message: "repository storage failed".to_owned(),
    }
}

/// A malformed batch response is a storage failure too; D1 always answers
/// one result per statement.
fn storage_failure() -> ApiError {
    storage_error("D1 batch returned an unexpected result count")
}

/// Check both address components before any state is touched. The CLI
/// validates the same grammar at parse time (`sekai_util::RepoName`).
fn validate_names(
    organization: &str,
    name: &str,
) -> std::result::Result<(RepoName, RepoName), ApiError> {
    let organization = RepoName::parse(organization).map_err(|err| ApiError {
        code: "invalid_name",
        message: format!("invalid organization: {err}"),
    })?;
    let name = RepoName::parse(name).map_err(|err| ApiError {
        code: "invalid_name",
        message: format!("invalid repository name: {err}"),
    })?;
    Ok((organization, name))
}

/// Reject an oversized description before it is logged or stored. The cap
/// is byte-based like the address components and comfortably below D1's
/// limits.
fn validate_description(description: Option<&str>) -> std::result::Result<(), ApiError> {
    if description.is_some_and(|description| description.len() > MAX_DESCRIPTION_BYTES) {
        return Err(ApiError {
            code: "invalid_description",
            message: format!("description exceeds {MAX_DESCRIPTION_BYTES} bytes"),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::test_support;
    use sqlx::Row;
    use sqlx::sqlite::SqlitePool;

    async fn seed_repository(
        pool: &SqlitePool,
        organization_id: &Uuid,
        repository_id: &Uuid,
        name: &str,
    ) {
        let history_id = Uuid::now_v7();
        test_support::seed_history(pool, &history_id).await;
        test_support::seed_repository(pool, organization_id, repository_id, &history_id, name)
            .await;
    }

    async fn star_rows(pool: &SqlitePool) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM repository_stars")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[test]
    fn reads_create_repo_body() {
        let body: CreateRepo = serde_json::from_str(
            r#"{"organization":"my-org","name":"my-project","description":"My new repository"}"#,
        )
        .unwrap();
        assert_eq!(body.organization, "my-org");
        assert_eq!(body.name, "my-project");
        assert_eq!(body.description.as_deref(), Some("My new repository"));

        let body: CreateRepo =
            serde_json::from_str(r#"{"organization":"my-org","name":"my-project"}"#).unwrap();
        assert_eq!(body.description, None);

        assert!(serde_json::from_str::<CreateRepo>(r#"{"organization":"my-org"}"#).is_err());
    }

    #[test]
    fn generates_uuid_v7_ids() {
        let id = new_repository_id();
        assert_eq!(id.get_version_num(), 7);
        assert_eq!(id.as_bytes().len(), 16);
    }

    #[test]
    fn reads_stored_repo_rows() {
        let row: RepoRow = serde_json::from_str(
            r#"{"organization":"my-org","name":"my-project","description":null}"#,
        )
        .unwrap();
        assert_eq!(row.organization, "my-org");
        assert_eq!(row.name, "my-project");
        assert_eq!(row.description, None);
        assert_eq!(row.size_bytes, 0);

        let row: RepoRow = serde_json::from_str(
            r#"{"organization":"my-org","name":"my-project","description":"held","sizeBytes":2048}"#,
        )
        .unwrap();
        assert_eq!(row.description.as_deref(), Some("held"));
        assert_eq!(row.size_bytes, 2048);
    }

    #[test]
    fn renders_repo_record() {
        let record = RepoRecord {
            organization: "my-org".to_owned(),
            name: "my-project".to_owned(),
            description: Some("My new repository".to_owned()),
            created: true,
        };
        assert_eq!(
            serde_json::to_string(&record).unwrap(),
            r#"{"organization":"my-org","name":"my-project","description":"My new repository","created":true}"#
        );
        let record = RepoRecord {
            organization: "my-org".to_owned(),
            name: "my-project".to_owned(),
            description: None,
            created: false,
        };
        assert_eq!(
            serde_json::to_string(&record).unwrap(),
            r#"{"organization":"my-org","name":"my-project","description":null,"created":false}"#
        );
    }

    #[test]
    fn renders_repo_row() {
        let row = RepoRow {
            organization: "my-org".to_owned(),
            name: "my-project".to_owned(),
            description: Some("My new repository".to_owned()),
            size_bytes: 2048,
        };
        assert_eq!(
            serde_json::to_string(&row).unwrap(),
            r#"{"organization":"my-org","name":"my-project","description":"My new repository","sizeBytes":2048}"#
        );
    }

    #[test]
    fn renders_repo_detail_and_star_state() {
        let detail = RepoDetail {
            organization: "my-org".to_owned(),
            name: "my-project".to_owned(),
            description: None,
            star_count: 3,
            starred: true,
            dimensions: vec![DimensionSize {
                dimension: "overworld".to_owned(),
                bytes: 1024,
            }],
        };
        assert_eq!(
            serde_json::to_string(&detail).unwrap(),
            r#"{"organization":"my-org","name":"my-project","description":null,"starCount":3,"starred":true,"dimensions":[{"dimension":"overworld","bytes":1024}]}"#
        );

        let state = StarState {
            starred: false,
            star_count: 2,
        };
        assert_eq!(
            serde_json::to_string(&state).unwrap(),
            r#"{"starred":false,"starCount":2}"#
        );
    }

    #[test]
    fn reads_and_renders_stargazer_rows() {
        let row: StargazerRow = serde_json::from_str(
            r#"{"user_id":[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16],"display_name":"topi","avatar_url":null}"#,
        )
        .unwrap();
        assert_eq!(
            row.user_id,
            Uuid::from_bytes([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16])
        );
        assert_eq!(row.display_name, "topi");
        assert_eq!(row.avatar_url, None);

        let rows = vec![
            row,
            StargazerRow {
                user_id: Uuid::from_u128(2),
                display_name: "other".to_owned(),
                avatar_url: Some("https://example.com/avatar.png".to_owned()),
            },
        ];
        assert_eq!(
            serde_json::to_string(&rows).unwrap(),
            r#"[{"userId":"01020304-0506-0708-090a-0b0c0d0e0f10","displayName":"topi","avatarUrl":null},{"userId":"00000000-0000-0000-0000-000000000002","displayName":"other","avatarUrl":"https://example.com/avatar.png"}]"#
        );
    }

    #[test]
    fn validates_both_address_components() {
        let (organization, name) = validate_names("my-org", "my-project").unwrap();
        assert_eq!(organization.as_str(), "my-org");
        assert_eq!(name.as_str(), "my-project");

        let err = validate_names("", "my-project").unwrap_err();
        assert_eq!(err.code, "invalid_name");
        assert_eq!(
            err.message,
            "invalid organization: repository name is empty"
        );

        let err = validate_names("my-org", "a/b").unwrap_err();
        assert_eq!(err.code, "invalid_name");
        assert_eq!(
            err.message,
            "invalid repository name: repository name holds invalid character: '/'"
        );

        let err = validate_names("my-org", "..").unwrap_err();
        assert_eq!(err.code, "invalid_name");
    }

    #[test]
    fn validates_description_length() {
        assert!(validate_description(None).is_ok());
        assert!(validate_description(Some("")).is_ok());
        assert!(validate_description(Some(&"a".repeat(MAX_DESCRIPTION_BYTES))).is_ok());

        let err = validate_description(Some(&"a".repeat(MAX_DESCRIPTION_BYTES + 1))).unwrap_err();
        assert_eq!(err.code, "invalid_description");
        assert_eq!(
            err.message,
            format!("description exceeds {MAX_DESCRIPTION_BYTES} bytes")
        );

        // The cap is bytes, so two-byte characters count twice.
        let multibyte = "é".repeat(MAX_DESCRIPTION_BYTES / 2);
        assert!(validate_description(Some(&multibyte)).is_ok());
        let too_long = "é".repeat(MAX_DESCRIPTION_BYTES / 2 + 1);
        assert!(validate_description(Some(&too_long)).is_err());
    }

    #[tokio::test]
    async fn stores_the_organization_id_and_reads_its_name_back() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;

        let history_id = Uuid::now_v7();
        test_support::seed_history(&pool, &history_id).await;

        let repository_id = Uuid::now_v7();
        let inserted = sqlx::query(INSERT_REPO)
            .bind(repository_id.as_bytes().to_vec())
            .bind(organization_id.as_bytes().to_vec())
            .bind(history_id.as_bytes().to_vec())
            .bind("my-project")
            .bind(Option::<String>::None)
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(inserted.len(), 1);

        let rows = sqlx::query(SELECT_REPO)
            .bind(organization_id.as_bytes().to_vec())
            .bind("my-project")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(
            rows[0].try_get::<String, _>("organization").unwrap(),
            "my-org"
        );

        // The second insert conflicts and leaves the stored row untouched.
        let duplicate = sqlx::query(INSERT_REPO)
            .bind(Uuid::now_v7().as_bytes().to_vec())
            .bind(organization_id.as_bytes().to_vec())
            .bind(history_id.as_bytes().to_vec())
            .bind("my-project")
            .bind(Some("changed"))
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(duplicate.is_empty());
        let description: Option<String> =
            sqlx::query_scalar("SELECT description FROM repositories WHERE name = 'my-project'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(description, None);
        let stored_history: Vec<u8> =
            sqlx::query_scalar("SELECT history_id FROM repositories WHERE name = 'my-project'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(stored_history, history_id.as_bytes().to_vec());
    }

    #[tokio::test]
    async fn stars_are_unique_per_user_and_reported_on_the_detail() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;
        let repository_id = Uuid::now_v7();
        seed_repository(&pool, &organization_id, &repository_id, "my-project").await;
        let viewer = Uuid::now_v7();
        let other = Uuid::now_v7();
        test_support::seed_user(&pool, &viewer, "viewer").await;
        test_support::seed_user(&pool, &other, "other").await;

        // The viewer stars twice; the primary key keeps one row. The write
        // resolves the id by address, so it binds the wire address plus user.
        for user in [&viewer, &other, &viewer] {
            sqlx::query(INSERT_STAR)
                .bind("my-org")
                .bind("my-project")
                .bind(user.as_bytes().to_vec())
                .execute(&pool)
                .await
                .unwrap();
        }
        assert_eq!(star_rows(&pool).await, 2);

        // A missing address inserts nothing; the paired detail read is the 404.
        sqlx::query(INSERT_STAR)
            .bind("my-org")
            .bind("missing")
            .bind(viewer.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(star_rows(&pool).await, 2);

        let anonymous = sqlx::query(SELECT_REPO_DETAIL)
            .bind("my-org")
            .bind("my-project")
            .bind(Option::<Vec<u8>>::None)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(anonymous.try_get::<i64, _>("star_count").unwrap(), 2);
        assert_eq!(anonymous.try_get::<i64, _>("starred").unwrap(), 0);

        let signed_in = sqlx::query(SELECT_REPO_DETAIL)
            .bind("my-org")
            .bind("my-project")
            .bind(viewer.as_bytes().to_vec())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(signed_in.try_get::<i64, _>("star_count").unwrap(), 2);
        assert_eq!(signed_in.try_get::<i64, _>("starred").unwrap(), 1);

        let missing = sqlx::query(SELECT_REPO_DETAIL)
            .bind("my-org")
            .bind("missing")
            .bind(Option::<Vec<u8>>::None)
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert!(missing.is_none());
    }

    #[tokio::test]
    async fn lists_stargazers_of_one_repository_in_name_order() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;
        let repository_id = Uuid::now_v7();
        let other_repository_id = Uuid::now_v7();
        seed_repository(&pool, &organization_id, &repository_id, "my-project").await;
        seed_repository(
            &pool,
            &organization_id,
            &other_repository_id,
            "other-project",
        )
        .await;

        let topi = Uuid::now_v7();
        let alice = Uuid::now_v7();
        let outsider = Uuid::now_v7();
        test_support::seed_user(&pool, &topi, "topi").await;
        test_support::seed_user(&pool, &alice, "alice").await;
        test_support::seed_user(&pool, &outsider, "outsider").await;
        sqlx::query("UPDATE users SET avatar_url = ? WHERE id = ?")
            .bind("https://example.com/topi.png")
            .bind(topi.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();

        for (repository, user) in [
            (&repository_id, &topi),
            (&repository_id, &alice),
            (&other_repository_id, &outsider),
        ] {
            sqlx::query("INSERT INTO repository_stars (repository_id, user_id) VALUES (?, ?)")
                .bind(repository.as_bytes().to_vec())
                .bind(user.as_bytes().to_vec())
                .execute(&pool)
                .await
                .unwrap();
        }

        let rows = sqlx::query(SELECT_STARGAZERS)
            .bind("my-org")
            .bind("my-project")
            .fetch_all(&pool)
            .await
            .unwrap();
        let stargazers: Vec<String> = rows
            .iter()
            .map(|row| row.try_get::<String, _>("display_name").unwrap())
            .collect();
        assert_eq!(stargazers, ["alice", "topi"]);
        assert_eq!(
            rows[1].try_get::<Option<String>, _>("avatar_url").unwrap(),
            Some("https://example.com/topi.png".to_owned())
        );

        // A repository without stars exists but answers with an empty list;
        // the handler's existence read, not this query, is the 404.
        let rows = sqlx::query(SELECT_STARGAZERS)
            .bind("my-org")
            .bind("missing")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(rows.is_empty());
    }

    #[tokio::test]
    async fn unstarring_and_deleting_reclaim_star_rows() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;
        let repository_id = Uuid::now_v7();
        seed_repository(&pool, &organization_id, &repository_id, "my-project").await;
        let user = Uuid::now_v7();
        test_support::seed_user(&pool, &user, "topi").await;

        sqlx::query(INSERT_STAR)
            .bind("my-org")
            .bind("my-project")
            .bind(user.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        // Unstarring is idempotent too, and a missing address deletes nothing.
        for _ in 0..2 {
            sqlx::query(DELETE_STAR)
                .bind("my-org")
                .bind("my-project")
                .bind(user.as_bytes().to_vec())
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::query(DELETE_STAR)
            .bind("my-org")
            .bind("missing")
            .bind(user.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(star_rows(&pool).await, 0);

        sqlx::query(INSERT_STAR)
            .bind("my-org")
            .bind("my-project")
            .bind(user.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM repositories WHERE id = ?")
            .bind(repository_id.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(star_rows(&pool).await, 0, "repository deletes cascade");

        let repository_id = Uuid::now_v7();
        seed_repository(&pool, &organization_id, &repository_id, "again").await;
        sqlx::query(INSERT_STAR)
            .bind("my-org")
            .bind("again")
            .bind(user.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM users WHERE id = ?")
            .bind(user.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(star_rows(&pool).await, 0, "account deletes cascade");
    }

    #[tokio::test]
    async fn listing_query_joins_the_active_main_root() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;
        let with_root = Uuid::now_v7();
        let without_root = Uuid::now_v7();
        seed_repository(&pool, &organization_id, &with_root, "with-root").await;
        seed_repository(&pool, &organization_id, &without_root, "empty").await;
        let history: Vec<u8> =
            sqlx::query_scalar("SELECT history_id FROM repositories WHERE id = ?")
                .bind(with_root.as_bytes().to_vec())
                .fetch_one(&pool)
                .await
                .unwrap();
        let root = vec![0x11u8; 32];
        let root_node = vec![1u8, 2, 3];
        sqlx::query("INSERT INTO root_tree (history_id, hash, node) VALUES (?, ?, ?)")
            .bind(&history)
            .bind(&root)
            .bind(&root_node)
            .execute(&pool)
            .await
            .unwrap();
        let commit = vec![0x22u8; 32];
        sqlx::query(
            "INSERT INTO commits (history_id, commit_hash, created_at_ms, root_hash)
             VALUES (?, ?, 1, ?)",
        )
        .bind(&history)
        .bind(&commit)
        .bind(&root)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
             VALUES (?, ?, 'refs/heads/main', ?, 1)",
        )
        .bind(with_root.as_bytes().to_vec())
        .bind(&history)
        .bind(&commit)
        .execute(&pool)
        .await
        .unwrap();

        let rows = sqlx::query(SELECT_REPOS_BY_ORGANIZATION)
            .bind("my-org")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].try_get::<String, _>("name").unwrap(), "empty");
        assert!(
            rows[0]
                .try_get::<Option<Vec<u8>>, _>("root_hash")
                .unwrap()
                .is_none()
        );
        assert_eq!(rows[1].try_get::<String, _>("name").unwrap(), "with-root");
        assert_eq!(
            rows[1].try_get::<Vec<u8>, _>("history_id").unwrap(),
            history
        );
        assert_eq!(
            rows[1].try_get::<Option<Vec<u8>>, _>("root_hash").unwrap(),
            Some(root)
        );
        assert_eq!(
            rows[1].try_get::<Option<Vec<u8>>, _>("root_node").unwrap(),
            Some(root_node)
        );
    }

    #[tokio::test]
    async fn recreate_keeps_the_original_history_and_orphans_none() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;

        let history_id = Uuid::now_v7();
        sqlx::query(INSERT_HISTORY)
            .bind(history_id.as_bytes().to_vec())
            .bind(organization_id.as_bytes().to_vec())
            .bind("my-project")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(INSERT_REPO)
            .bind(Uuid::now_v7().as_bytes().to_vec())
            .bind(organization_id.as_bytes().to_vec())
            .bind(history_id.as_bytes().to_vec())
            .bind("my-project")
            .bind(Option::<String>::None)
            .fetch_all(&pool)
            .await
            .unwrap();

        // Re-create with fresh ids: the conditional history insert is a no-op
        // and the repository conflict keeps the stored history.
        let other_history = Uuid::now_v7();
        sqlx::query(INSERT_HISTORY)
            .bind(other_history.as_bytes().to_vec())
            .bind(organization_id.as_bytes().to_vec())
            .bind("my-project")
            .execute(&pool)
            .await
            .unwrap();
        let duplicate = sqlx::query(INSERT_REPO)
            .bind(Uuid::now_v7().as_bytes().to_vec())
            .bind(organization_id.as_bytes().to_vec())
            .bind(other_history.as_bytes().to_vec())
            .bind("my-project")
            .bind(Option::<String>::None)
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(duplicate.is_empty());

        let histories: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM histories")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(histories, 1, "re-create must not orphan a history");
        let stored: Vec<u8> =
            sqlx::query_scalar("SELECT history_id FROM repositories WHERE name = 'my-project'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(stored, history_id.as_bytes().to_vec());
    }

    #[tokio::test]
    async fn rejects_an_unknown_organization() {
        let pool = test_support::pool().await;
        let history_id = Uuid::now_v7();
        test_support::seed_history(&pool, &history_id).await;
        let result = sqlx::query(INSERT_REPO)
            .bind(Uuid::now_v7().as_bytes().to_vec())
            .bind(Uuid::now_v7().as_bytes().to_vec())
            .bind(history_id.as_bytes().to_vec())
            .bind("my-project")
            .bind(Option::<String>::None)
            .execute(&pool)
            .await;
        assert!(result.is_err(), "the organization foreign key must hold");
    }
}
