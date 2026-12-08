//! Repository endpoints under `/v1/repos` (ADR-0041, ADR-0042, ADR-0043).
//!
//! Creation validates the address and records it in the D1 repository
//! registry bound as `DB` (ADR-0044). Every repository gets an immutable
//! UUID v7 primary key, stored as a 16-byte BLOB and kept internal, so a
//! future rename or transfer can change the `organization/name` address
//! without changing its identity. The owning organization is also keyed by
//! its immutable id, while the wire keeps its name: the signed-in user must
//! belong to the organization before a repository can be created in it.
//! Re-creating an existing repository is idempotent and reports
//! `created: false`; listing reads the registry in address order.

use sekai_util::RepoName;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::{
    D1Database, D1Type, Env, Request, Response, Result, RouteContext, console_error, console_log,
};

use super::DB_BINDING;
use super::auth;
use crate::error::ApiError;
use crate::origin::AllowedOrigin;

/// A returned row means this call inserted the repository; a conflict
/// returns none, which keeps the stored record - and its internal id -
/// untouched.
const INSERT_REPO: &str = "\
INSERT INTO repositories (id, organization, name, description)
VALUES (?1, ?2, ?3, ?4)
ON CONFLICT (organization, name) DO NOTHING
RETURNING id";

const SELECT_REPO: &str = "\
SELECT o.name AS organization, r.name, r.description
FROM repositories r
JOIN organizations o ON o.id = r.organization
WHERE r.organization = ?1 AND r.name = ?2";

const SELECT_REPOS: &str = "\
SELECT o.name AS organization, r.name, r.description
FROM repositories r
JOIN organizations o ON o.id = r.organization
ORDER BY o.name, r.name";

const SELECT_REPOS_BY_ORGANIZATION: &str = "\
SELECT o.name AS organization, r.name, r.description
FROM repositories r
JOIN organizations o ON o.id = r.organization
WHERE o.name = ?1
ORDER BY o.name, r.name";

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
/// (ADR-0043).
#[derive(Deserialize, Serialize)]
struct RepoRow {
    organization: String,
    name: String,
    description: Option<String>,
}

/// The UUID a conditional insert or lookup reports through `id`.
#[derive(Deserialize)]
struct IdRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    id: Uuid,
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
    statement
        .all()
        .await
        .map_err(storage_error)?
        .results::<RepoRow>()
        .map_err(storage_error)
}

/// Create a repository. The explicit init is idempotent (ADR-0026): a
/// second request leaves the stored record intact and reports
/// `created: false`. The caller must be signed in and belong to the
/// organization that owns the address.
pub async fn create(mut req: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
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
/// existing address returns its original row instead.
async fn record_repo(
    db: &D1Database,
    organization_id: &Uuid,
    name: &RepoName,
    description: Option<&str>,
) -> std::result::Result<RepoRecord, ApiError> {
    let id = new_repository_id();
    let insert = db
        .prepare(INSERT_REPO)
        .bind_refs(&[
            D1Type::Blob(id.as_bytes()),
            D1Type::Blob(organization_id.as_bytes()),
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
        .batch(vec![insert, select])
        .await
        .map_err(storage_error)?;
    let [inserted, selected] =
        <[worker::D1Result; 2]>::try_from(results).map_err(|_| storage_failure())?;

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

fn unauthorized() -> ApiError {
    ApiError {
        code: "unauthorized",
        message: "sign-in is required".to_owned(),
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

        let row: RepoRow = serde_json::from_str(
            r#"{"organization":"my-org","name":"my-project","description":"held"}"#,
        )
        .unwrap();
        assert_eq!(row.description.as_deref(), Some("held"));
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
        };
        assert_eq!(
            serde_json::to_string(&row).unwrap(),
            r#"{"organization":"my-org","name":"my-project","description":"My new repository"}"#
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

        let repository_id = Uuid::now_v7();
        let inserted = sqlx::query(INSERT_REPO)
            .bind(repository_id.as_bytes().to_vec())
            .bind(organization_id.as_bytes().to_vec())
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
    }

    #[tokio::test]
    async fn rejects_an_unknown_organization() {
        let pool = test_support::pool().await;
        let result = sqlx::query(INSERT_REPO)
            .bind(Uuid::now_v7().as_bytes().to_vec())
            .bind(Uuid::now_v7().as_bytes().to_vec())
            .bind("my-project")
            .bind(Option::<String>::None)
            .execute(&pool)
            .await;
        assert!(result.is_err(), "the organization foreign key must hold");
    }
}
