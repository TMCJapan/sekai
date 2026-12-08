//! Organization endpoints under `/v1/organizations`.
//!
//! An organization is the namespace a repository address starts with
//! (`organization/name`). Its id is an immutable UUID v7 stored as a
//! 16-byte BLOB; the unique name is the wire-facing identifier. Creating an
//! organization also records the signed-in creator as a member, so the
//! repository form can offer exactly the organizations the user belongs to.

use sekai_util::RepoName;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::{D1Type, Request, Response, Result, RouteContext, console_error, console_log};

use super::DB_BINDING;
use super::auth;
use crate::error::ApiError;
use crate::origin::AllowedOrigin;

/// Insert the organization unless the name is taken. `RETURNING id` reports
/// a row only for the caller that performed the insert, which keeps a
/// duplicate (or a concurrent race) from gaining membership.
const INSERT_ORGANIZATION: &str = "\
INSERT INTO organizations (id, name)
VALUES (?1, ?2)
ON CONFLICT (name) DO NOTHING
RETURNING id";

/// Add the creator as a member only for the organization this request
/// inserted. A duplicate name leaves no row for the freshly generated id, so
/// the statement is a no-op instead of joining someone else's organization.
const INSERT_MEMBER: &str = "\
INSERT INTO organization_members (organization_id, user_id)
SELECT ?1, ?2
WHERE EXISTS (SELECT 1 FROM organizations WHERE id = ?1)";

const SELECT_ORGANIZATIONS: &str = "\
SELECT o.name
FROM organizations o
JOIN organization_members m ON m.organization_id = o.id
WHERE m.user_id = ?1
ORDER BY o.name";

/// Resolve one organization by its public name. The detail response reuses
/// [`OrganizationRow`], so the query selects the same shape.
const SELECT_ORGANIZATION: &str = "SELECT name FROM organizations WHERE name = ?1";

/// Public member profiles of one organization: only the display name and
/// avatar the site already presents, never account ids or provider details.
const SELECT_MEMBERS: &str = "\
SELECT u.display_name, u.avatar_url
FROM organization_members m
JOIN users u ON u.id = m.user_id
JOIN organizations o ON o.id = m.organization_id
WHERE o.name = ?1
ORDER BY u.display_name, u.id";

/// `POST /v1/organizations` request body.
#[derive(Deserialize)]
struct CreateOrganization {
    name: String,
}

/// A successful organization creation. The internal id stays off the wire.
#[derive(Serialize)]
struct OrganizationRecord {
    name: String,
    created: bool,
}

/// One organization the signed-in user belongs to, as offered by the
/// repository form.
#[derive(Deserialize, Serialize)]
struct OrganizationRow {
    name: String,
}

/// The UUID a conditional insert reports through `RETURNING id`.
#[derive(Deserialize)]
struct IdRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    id: Uuid,
}

/// One public member of an organization, as shown on the organization page.
#[derive(Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct MemberRow {
    display_name: String,
    avatar_url: Option<String>,
}

/// List the organizations the signed-in user belongs to, in name order.
pub async fn list(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(user_id) = auth::current_user_id(&request, &ctx.env, &db).await? else {
        return unauthorized().respond(401);
    };
    console_log!("GET /v1/organizations: user={user_id}");
    let organizations = match list_organizations(&db, &user_id).await {
        Ok(organizations) => organizations,
        Err(err) => return err.respond(500),
    };
    Response::from_json(&organizations)
}

async fn list_organizations(
    db: &worker::D1Database,
    user_id: &Uuid,
) -> std::result::Result<Vec<OrganizationRow>, ApiError> {
    db.prepare(SELECT_ORGANIZATIONS)
        .bind_refs(&[D1Type::Blob(user_id.as_bytes())])
        .map_err(storage_error)?
        .all()
        .await
        .map_err(storage_error)?
        .results::<OrganizationRow>()
        .map_err(storage_error)
}

/// `GET /v1/organizations/:name`: public organization detail. A missing name
/// answers 404 so the site can tell an unknown organization from one that has
/// no repositories or members yet.
pub async fn detail(_: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(name) = ctx.param("name").cloned() else {
        return organization_not_found("").respond(404);
    };
    console_log!("GET /v1/organizations/{name}");
    match find_organization(&db, &name).await {
        Ok(Some(organization)) => Response::from_json(&organization),
        Ok(None) => organization_not_found(&name).respond(404),
        Err(err) => err.respond(500),
    }
}

/// `GET /v1/organizations/:name/members`: public member profiles, in display
/// name order. The organization is resolved first so an empty list stays a
/// valid answer only for an existing organization.
pub async fn members(_: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(name) = ctx.param("name").cloned() else {
        return organization_not_found("").respond(404);
    };
    console_log!("GET /v1/organizations/{name}/members");
    match find_organization(&db, &name).await {
        Ok(Some(_)) => {}
        Ok(None) => return organization_not_found(&name).respond(404),
        Err(err) => return err.respond(500),
    }
    match list_members(&db, &name).await {
        Ok(members) => Response::from_json(&members),
        Err(err) => err.respond(500),
    }
}

async fn find_organization(
    db: &worker::D1Database,
    name: &str,
) -> std::result::Result<Option<OrganizationRow>, ApiError> {
    db.prepare(SELECT_ORGANIZATION)
        .bind_refs(&[D1Type::Text(name)])
        .map_err(storage_error)?
        .first(None)
        .await
        .map_err(storage_error)
}

async fn list_members(
    db: &worker::D1Database,
    name: &str,
) -> std::result::Result<Vec<MemberRow>, ApiError> {
    db.prepare(SELECT_MEMBERS)
        .bind_refs(&[D1Type::Text(name)])
        .map_err(storage_error)?
        .all()
        .await
        .map_err(storage_error)?
        .results::<MemberRow>()
        .map_err(storage_error)
}

/// Create an organization for the signed-in user. The insert and the
/// member row run in one D1 batch, so a crash cannot leave an organization
/// without its creator.
pub async fn create(mut request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(user_id) = auth::current_user_id(&request, &ctx.env, &db).await? else {
        return unauthorized().respond(401);
    };
    let body: CreateOrganization = match request.json().await {
        Ok(body) => body,
        Err(err) => {
            return ApiError {
                code: "bad_request",
                message: format!("invalid JSON body: {err}"),
            }
            .respond(400);
        }
    };
    let name = match RepoName::parse(&body.name) {
        Ok(name) => name,
        Err(err) => {
            return ApiError {
                code: "invalid_name",
                message: format!("invalid organization: {err}"),
            }
            .respond(422);
        }
    };
    console_log!(
        "POST /v1/organizations: user={} organization={:?}",
        user_id,
        name.as_str()
    );

    let created = match insert_organization(&db, &user_id, &name).await {
        Ok(created) => created,
        Err(err) => return err.respond(500),
    };
    if !created {
        return ApiError {
            code: "organization_exists",
            message: format!("organization {:?} already exists", name.as_str()),
        }
        .respond(409);
    }

    Ok(Response::from_json(&OrganizationRecord {
        name: name.as_str().to_owned(),
        created: true,
    })?
    .with_status(201))
}

async fn insert_organization(
    db: &worker::D1Database,
    user_id: &Uuid,
    name: &RepoName,
) -> std::result::Result<bool, ApiError> {
    let id = Uuid::now_v7();
    let insert = db
        .prepare(INSERT_ORGANIZATION)
        .bind_refs(&[D1Type::Blob(id.as_bytes()), D1Type::Text(name.as_str())])
        .map_err(storage_error)?;
    let member = db
        .prepare(INSERT_MEMBER)
        .bind_refs(&[
            D1Type::Blob(id.as_bytes()),
            D1Type::Blob(user_id.as_bytes()),
        ])
        .map_err(storage_error)?;
    let results = db
        .batch(vec![insert, member])
        .await
        .map_err(storage_error)?;
    let [inserted, _] = <[worker::D1Result; 2]>::try_from(results)
        .map_err(|_| storage_error("D1 batch returned an unexpected result count"))?;

    Ok(inserted
        .results::<IdRow>()
        .map_err(storage_error)?
        .into_iter()
        .any(|row| row.id == id))
}

fn unauthorized() -> ApiError {
    ApiError {
        code: "unauthorized",
        message: "sign-in is required".to_owned(),
    }
}

fn organization_not_found(name: &str) -> ApiError {
    ApiError {
        code: "organization_not_found",
        message: format!("organization {name:?} does not exist"),
    }
}

fn storage_error(err: impl std::fmt::Display) -> ApiError {
    console_error!("organization storage failed: {err}");
    ApiError {
        code: "storage_error",
        message: "organization storage failed".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::test_support;
    use sqlx::Row;

    #[test]
    fn reads_create_organization_body() {
        let body: CreateOrganization = serde_json::from_str(r#"{"name":"my-org"}"#).unwrap();
        assert_eq!(body.name, "my-org");
        assert!(serde_json::from_str::<CreateOrganization>("{}").is_err());
    }

    #[test]
    fn renders_organization_record() {
        let record = OrganizationRecord {
            name: "my-org".to_owned(),
            created: true,
        };
        assert_eq!(
            serde_json::to_string(&record).unwrap(),
            r#"{"name":"my-org","created":true}"#
        );
    }

    #[test]
    fn renders_organization_rows() {
        let rows = vec![
            OrganizationRow {
                name: "my-org".to_owned(),
            },
            OrganizationRow {
                name: "other".to_owned(),
            },
        ];
        assert_eq!(
            serde_json::to_string(&rows).unwrap(),
            r#"[{"name":"my-org"},{"name":"other"}]"#
        );
    }

    #[test]
    fn reads_and_renders_member_rows() {
        let member: MemberRow =
            serde_json::from_str(r#"{"display_name":"topi","avatar_url":null}"#).unwrap();
        assert_eq!(member.display_name, "topi");
        assert_eq!(member.avatar_url, None);

        let members = vec![
            member,
            MemberRow {
                display_name: "other".to_owned(),
                avatar_url: Some("https://example.com/avatar.png".to_owned()),
            },
        ];
        assert_eq!(
            serde_json::to_string(&members).unwrap(),
            r#"[{"displayName":"topi","avatarUrl":null},{"displayName":"other","avatarUrl":"https://example.com/avatar.png"}]"#
        );
    }

    #[tokio::test]
    async fn creates_the_organization_and_creator_membership_together() {
        let pool = test_support::pool().await;
        let user = Uuid::now_v7();
        test_support::seed_user(&pool, &user, "topi").await;

        let organization_id = Uuid::now_v7();
        let inserted = sqlx::query(INSERT_ORGANIZATION)
            .bind(organization_id.as_bytes().to_vec())
            .bind("my-org")
            .fetch_all(&pool)
            .await
            .unwrap();
        sqlx::query(INSERT_MEMBER)
            .bind(organization_id.as_bytes().to_vec())
            .bind(user.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();

        assert_eq!(inserted.len(), 1);
        let memberships: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM organization_members
             WHERE organization_id = ? AND user_id = ?",
        )
        .bind(organization_id.as_bytes().to_vec())
        .bind(user.as_bytes().to_vec())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(memberships, 1);
    }

    #[tokio::test]
    async fn a_duplicate_name_grants_no_membership() {
        let pool = test_support::pool().await;
        let creator = Uuid::now_v7();
        let other = Uuid::now_v7();
        test_support::seed_user(&pool, &creator, "creator").await;
        test_support::seed_user(&pool, &other, "other").await;

        let organization_id = Uuid::now_v7();
        sqlx::query(INSERT_ORGANIZATION)
            .bind(organization_id.as_bytes().to_vec())
            .bind("my-org")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(INSERT_MEMBER)
            .bind(organization_id.as_bytes().to_vec())
            .bind(creator.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();

        // The duplicate's freshly generated id does not exist, so neither
        // statement writes anything.
        let duplicate_id = Uuid::now_v7();
        let inserted = sqlx::query(INSERT_ORGANIZATION)
            .bind(duplicate_id.as_bytes().to_vec())
            .bind("my-org")
            .fetch_all(&pool)
            .await
            .unwrap();
        sqlx::query(INSERT_MEMBER)
            .bind(duplicate_id.as_bytes().to_vec())
            .bind(other.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();

        assert!(inserted.is_empty());
        let memberships: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM organization_members WHERE organization_id = ?",
        )
        .bind(organization_id.as_bytes().to_vec())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(memberships, 1);
    }

    #[tokio::test]
    async fn lists_only_the_users_organizations_in_name_order() {
        let pool = test_support::pool().await;
        let user = Uuid::now_v7();
        let other = Uuid::now_v7();
        test_support::seed_user(&pool, &user, "topi").await;
        test_support::seed_user(&pool, &other, "other").await;

        for (id, name, member) in [
            (Uuid::now_v7(), "zeta", &user),
            (Uuid::now_v7(), "alpha", &user),
            (Uuid::now_v7(), "other-org", &other),
        ] {
            test_support::seed_organization(&pool, &id, name).await;
            sqlx::query(
                "INSERT INTO organization_members (organization_id, user_id)
                 VALUES (?, ?)",
            )
            .bind(id.as_bytes().to_vec())
            .bind(member.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        }

        let rows = sqlx::query(SELECT_ORGANIZATIONS)
            .bind(user.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        let names: Vec<String> = rows
            .iter()
            .map(|row| row.try_get::<String, _>("name").unwrap())
            .collect();
        assert_eq!(names, ["alpha", "zeta"]);
    }

    #[tokio::test]
    async fn finds_an_organization_by_name() {
        let pool = test_support::pool().await;
        test_support::seed_organization(&pool, &Uuid::now_v7(), "my-org").await;

        let found: Option<String> = sqlx::query_scalar(SELECT_ORGANIZATION)
            .bind("my-org")
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert_eq!(found.as_deref(), Some("my-org"));

        let missing: Option<String> = sqlx::query_scalar(SELECT_ORGANIZATION)
            .bind("other")
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert!(missing.is_none());
    }

    #[tokio::test]
    async fn lists_members_of_one_organization_in_name_order() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        let other_organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;
        test_support::seed_organization(&pool, &other_organization_id, "other-org").await;

        let topi = Uuid::now_v7();
        let alice = Uuid::now_v7();
        let outsider = Uuid::now_v7();
        test_support::seed_user(&pool, &topi, "topi").await;
        test_support::seed_user(&pool, &alice, "alice").await;
        test_support::seed_user(&pool, &outsider, "outsider").await;

        for (organization, user) in [
            (&organization_id, &topi),
            (&organization_id, &alice),
            (&other_organization_id, &outsider),
        ] {
            sqlx::query(
                "INSERT INTO organization_members (organization_id, user_id)
                 VALUES (?, ?)",
            )
            .bind(organization.as_bytes().to_vec())
            .bind(user.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        }

        let rows = sqlx::query(SELECT_MEMBERS)
            .bind("my-org")
            .fetch_all(&pool)
            .await
            .unwrap();
        let names: Vec<String> = rows
            .iter()
            .map(|row| row.try_get::<String, _>("display_name").unwrap())
            .collect();
        assert_eq!(names, ["alice", "topi"]);
    }
}
