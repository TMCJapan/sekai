//! Public account profiles under `/v1/users`.
//!
//! A profile is the display name and avatar every public listing already
//! shows, plus the account's join date, organization memberships, and the
//! repositories it starred. Account ids become public with the page address
//! (`/users/<id>`); provider identities, sessions, and emails stay private.

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::{
    D1Database, D1Type, Request, Response, Result, RouteContext, console_error, console_log,
};

use super::DB_BINDING;
use super::serialize_iso;
use crate::error::ApiError;
use crate::origin::AllowedOrigin;

/// The public profile row. `created_at` is Unix millis until serialization.
const SELECT_PROFILE: &str = "\
SELECT id AS user_id, display_name, avatar_url, created_at
FROM users
WHERE id = ?1";

/// Organizations the account belongs to, in name order. Organization
/// membership is already public through the organization member listing.
const SELECT_PROFILE_ORGANIZATIONS: &str = "\
SELECT o.name
FROM organization_members m
JOIN organizations o ON o.id = m.organization_id
WHERE m.user_id = ?1
ORDER BY o.name";

/// Repositories the account starred, in address order. The reverse index on
/// `repository_stars.user_id` serves this read (ADR-0048).
const SELECT_PROFILE_STARS: &str = "\
SELECT o.name AS organization, r.name, r.description
FROM repository_stars s
JOIN repositories r ON r.id = s.repository_id
JOIN organizations o ON o.id = r.organization
WHERE s.user_id = ?1
ORDER BY o.name, r.name";

/// A row of the `users` table.
#[derive(Deserialize)]
struct UserRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    user_id: Uuid,
    display_name: String,
    avatar_url: Option<String>,
    created_at: i64,
}

/// One organization on a public profile.
#[derive(Deserialize, Serialize)]
struct ProfileOrganization {
    name: String,
}

/// One starred repository on a public profile.
#[derive(Deserialize, Serialize)]
struct ProfileRepository {
    organization: String,
    name: String,
    description: Option<String>,
}

/// `GET /v1/users/:id`: the public profile page payload.
#[derive(Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct UserProfile {
    id: Uuid,
    display_name: String,
    avatar_url: Option<String>,
    #[serde(serialize_with = "serialize_iso")]
    created_at: i64,
    organizations: Vec<ProfileOrganization>,
    starred_repositories: Vec<ProfileRepository>,
}

/// `GET /v1/users/:id`: public profile detail. An unknown or malformed id
/// answers 404 so the site can render one not-found state.
pub async fn detail(_request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(raw) = ctx.param("id").cloned() else {
        return user_not_found("").respond(404);
    };
    let Ok(user_id) = Uuid::parse_str(raw.trim()) else {
        return user_not_found(&raw).respond(404);
    };
    console_log!("GET /v1/users/{user_id}");

    match find_profile(&db, &user_id).await {
        Ok(Some(profile)) => Response::from_json(&profile),
        Ok(None) => user_not_found(&raw).respond(404),
        Err(err) => err.respond(500),
    }
}

/// Read the profile and both public collections in one D1 batch, so a page
/// load stays one round trip. The account row decides existence; the other
/// two statements cannot return rows for a missing account because both
/// join tables cascade from `users`.
async fn find_profile(
    db: &D1Database,
    user_id: &Uuid,
) -> std::result::Result<Option<UserProfile>, ApiError> {
    let id = D1Type::Blob(user_id.as_bytes());
    let profile = db
        .prepare(SELECT_PROFILE)
        .bind_refs(std::slice::from_ref(&id))
        .map_err(storage_error)?;
    let organizations = db
        .prepare(SELECT_PROFILE_ORGANIZATIONS)
        .bind_refs(std::slice::from_ref(&id))
        .map_err(storage_error)?;
    let stars = db
        .prepare(SELECT_PROFILE_STARS)
        .bind_refs(std::slice::from_ref(&id))
        .map_err(storage_error)?;

    let results = db
        .batch(vec![profile, organizations, stars])
        .await
        .map_err(storage_error)?;
    let [profile, organizations, stars] = <[worker::D1Result; 3]>::try_from(results)
        .map_err(|_| storage_error("D1 batch returned an unexpected result count"))?;

    let Some(profile) = profile
        .results::<UserRow>()
        .map_err(storage_error)?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    Ok(Some(UserProfile {
        id: profile.user_id,
        display_name: profile.display_name,
        avatar_url: profile.avatar_url,
        created_at: profile.created_at,
        organizations: organizations
            .results::<ProfileOrganization>()
            .map_err(storage_error)?,
        starred_repositories: stars
            .results::<ProfileRepository>()
            .map_err(storage_error)?,
    }))
}

fn user_not_found(id: &str) -> ApiError {
    ApiError {
        code: "user_not_found",
        message: format!("account {id:?} does not exist"),
    }
}

fn storage_error(err: impl std::fmt::Display) -> ApiError {
    console_error!("user storage failed: {err}");
    ApiError {
        code: "storage_error",
        message: "user storage failed".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::test_support;
    use sqlx::Row;
    use sqlx::sqlite::SqlitePool;

    #[test]
    fn renders_the_public_profile() {
        let profile = UserProfile {
            id: Uuid::from_u128(1),
            display_name: "topi".to_owned(),
            avatar_url: None,
            created_at: 0,
            organizations: vec![ProfileOrganization {
                name: "my-org".to_owned(),
            }],
            starred_repositories: vec![ProfileRepository {
                organization: "my-org".to_owned(),
                name: "my-project".to_owned(),
                description: Some("held".to_owned()),
            }],
        };
        assert_eq!(
            serde_json::to_string(&profile).unwrap(),
            r#"{"id":"00000000-0000-0000-0000-000000000001","displayName":"topi","avatarUrl":null,"createdAt":"1970-01-01T00:00:00Z","organizations":[{"name":"my-org"}],"starredRepositories":[{"organization":"my-org","name":"my-project","description":"held"}]}"#
        );
    }

    #[test]
    fn reads_the_profile_row() {
        let row: UserRow = serde_json::from_str(
            r#"{"user_id":[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16],"display_name":"topi","avatar_url":null,"created_at":1700000000000}"#,
        )
        .unwrap();
        assert_eq!(
            row.user_id,
            Uuid::from_bytes([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16])
        );
        assert_eq!(row.display_name, "topi");
        assert_eq!(row.avatar_url, None);
        assert_eq!(row.created_at, 1_700_000_000_000);
    }

    async fn seed_profile(pool: &SqlitePool, user: &Uuid) {
        test_support::seed_user(pool, user, "topi").await;
        sqlx::query("UPDATE users SET avatar_url = ?, created_at = ? WHERE id = ?")
            .bind("https://example.com/topi.png")
            .bind(1_700_000_000_000_i64)
            .bind(user.as_bytes().to_vec())
            .execute(pool)
            .await
            .unwrap();
    }

    async fn seed_organization(pool: &SqlitePool, organization: &Uuid, name: &str) {
        test_support::seed_organization(pool, organization, name).await;
    }

    async fn join(pool: &SqlitePool, organization: &Uuid, user: &Uuid) {
        sqlx::query("INSERT INTO organization_members (organization_id, user_id) VALUES (?, ?)")
            .bind(organization.as_bytes().to_vec())
            .bind(user.as_bytes().to_vec())
            .execute(pool)
            .await
            .unwrap();
    }

    async fn seed_repository(
        pool: &SqlitePool,
        organization: &Uuid,
        repository: &Uuid,
        name: &str,
        description: Option<&str>,
    ) {
        let history = Uuid::now_v7();
        test_support::seed_history(pool, &history).await;
        sqlx::query(
            "INSERT INTO repositories (id, organization, history_id, name, description)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(repository.as_bytes().to_vec())
        .bind(organization.as_bytes().to_vec())
        .bind(history.as_bytes().to_vec())
        .bind(name)
        .bind(description)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn star(pool: &SqlitePool, repository: &Uuid, user: &Uuid) {
        sqlx::query("INSERT INTO repository_stars (repository_id, user_id) VALUES (?, ?)")
            .bind(repository.as_bytes().to_vec())
            .bind(user.as_bytes().to_vec())
            .execute(pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn reads_the_profile_organizations_and_stars() {
        let pool = test_support::pool().await;
        let user = Uuid::now_v7();
        seed_profile(&pool, &user).await;

        let other = Uuid::now_v7();
        test_support::seed_user(&pool, &other, "other").await;

        let my_org = Uuid::now_v7();
        let other_org = Uuid::now_v7();
        seed_organization(&pool, &my_org, "my-org").await;
        seed_organization(&pool, &other_org, "other-org").await;
        join(&pool, &other_org, &user).await;
        join(&pool, &my_org, &user).await;
        join(&pool, &my_org, &other).await;

        let my_project = Uuid::now_v7();
        let other_project = Uuid::now_v7();
        let unstarred = Uuid::now_v7();
        seed_repository(&pool, &my_org, &my_project, "my-project", Some("held")).await;
        seed_repository(&pool, &other_org, &other_project, "other-project", None).await;
        seed_repository(&pool, &my_org, &unstarred, "unstarred", None).await;
        star(&pool, &other_project, &user).await;
        star(&pool, &my_project, &user).await;
        star(&pool, &my_project, &other).await;

        let row = sqlx::query(SELECT_PROFILE)
            .bind(user.as_bytes().to_vec())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(row.try_get::<String, _>("display_name").unwrap(), "topi");
        assert_eq!(
            row.try_get::<i64, _>("created_at").unwrap(),
            1_700_000_000_000
        );

        let organizations = sqlx::query(SELECT_PROFILE_ORGANIZATIONS)
            .bind(user.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        let names: Vec<String> = organizations
            .iter()
            .map(|row| row.try_get::<String, _>("name").unwrap())
            .collect();
        assert_eq!(names, ["my-org", "other-org"]);

        let stars = sqlx::query(SELECT_PROFILE_STARS)
            .bind(user.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        let addresses: Vec<(String, String)> = stars
            .iter()
            .map(|row| {
                (
                    row.try_get::<String, _>("organization").unwrap(),
                    row.try_get::<String, _>("name").unwrap(),
                )
            })
            .collect();
        assert_eq!(
            addresses,
            [
                ("my-org".to_owned(), "my-project".to_owned()),
                ("other-org".to_owned(), "other-project".to_owned()),
            ]
        );
        assert_eq!(
            stars[0]
                .try_get::<Option<String>, _>("description")
                .unwrap(),
            Some("held".to_owned())
        );
    }

    #[tokio::test]
    async fn an_unknown_or_deleted_account_has_no_profile() {
        let pool = test_support::pool().await;
        let missing = Uuid::now_v7();
        let row = sqlx::query(SELECT_PROFILE)
            .bind(missing.as_bytes().to_vec())
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert!(row.is_none());

        let user = Uuid::now_v7();
        seed_profile(&pool, &user).await;
        let my_org = Uuid::now_v7();
        seed_organization(&pool, &my_org, "my-org").await;
        join(&pool, &my_org, &user).await;
        sqlx::query("DELETE FROM users WHERE id = ?")
            .bind(user.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();

        let organizations = sqlx::query(SELECT_PROFILE_ORGANIZATIONS)
            .bind(user.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(
            organizations.is_empty(),
            "memberships cascade with the account"
        );
    }
}
