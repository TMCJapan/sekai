//! Public account profiles and follows under `/v1/users`.
//!
//! A profile is the display name and avatar every public listing already
//! shows, plus the account's join date, follow counts, organization
//! memberships, and the repositories it starred. Account ids become public
//! with the page address (`/users/<id>`); provider identities, sessions, and
//! emails stay private. Signed-in accounts can follow another account once
//! and read the public following/follower listings.

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::{
    D1Database, D1Type, Request, Response, Result, RouteContext, console_error, console_log,
};

use super::DB_BINDING;
use super::auth;
use super::serialize_iso;
use super::viewer_json;
use crate::error::ApiError;
use crate::origin::{self, AllowedOrigin};

/// The public profile row. `?1` is the profile account and `?2` the viewer
/// (or NULL when anonymous), whose follow state fills `following`.
/// `created_at` is Unix millis until serialization. Counts come from the
/// trigger-maintained `user_metadata` row (ADR-0055), not a relation scan.
const SELECT_PROFILE: &str = "\
SELECT u.id AS user_id, u.display_name, u.avatar_url, u.created_at,
       COALESCE(m.follower_counts, 0) AS follower_count,
       COALESCE(m.following_user_counts, 0) AS following_count,
       COALESCE(m.following_organization_counts, 0) AS following_organization_count,
       EXISTS (SELECT 1
               FROM user_follows f
               WHERE f.followee_id = u.id AND f.follower_id = ?2) AS following
FROM users u
LEFT JOIN user_metadata m ON m.user_id = u.id
WHERE u.id = ?1";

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

/// Organizations the user ?1 follows, in name order (ADR-0057).
const SELECT_FOLLOWING_ORGANIZATIONS: &str = "\
SELECT o.name
FROM organization_follows f
JOIN organizations o ON o.id = f.organization_id
WHERE f.user_id = ?1
ORDER BY o.name";

const SELECT_USER_EXISTS: &str = "SELECT EXISTS (SELECT 1 FROM users WHERE id = ?1) AS exists_flag";

/// Accounts the user ?1 follows.
const SELECT_FOLLOWING: &str = "\
SELECT u.id AS user_id, u.display_name, u.avatar_url
FROM user_follows f
JOIN users u ON u.id = f.followee_id
WHERE f.follower_id = ?1
ORDER BY u.display_name, u.id";

/// Accounts that follow the user ?1.
const SELECT_FOLLOWERS: &str = "\
SELECT u.id AS user_id, u.display_name, u.avatar_url
FROM user_follows f
JOIN users u ON u.id = f.follower_id
WHERE f.followee_id = ?1
ORDER BY u.display_name, u.id";

/// Follow the account ?2 for user ?1. The target existence guard keeps a
/// missing account a clean no-op (the paired detail read answers 404), and
/// the primary key makes a repeat call leave the original row and timestamp
/// intact.
const INSERT_FOLLOW: &str = "\
INSERT INTO user_follows (follower_id, followee_id)
SELECT ?1, ?2
WHERE ?1 <> ?2
  AND EXISTS (SELECT 1 FROM users WHERE id = ?2)
ON CONFLICT (follower_id, followee_id) DO NOTHING";

/// Remove user ?1's follow of account ?2. A missing follow is a no-op.
const DELETE_FOLLOW: &str = "\
DELETE FROM user_follows
WHERE follower_id = ?1 AND followee_id = ?2";

/// The follow state of account ?2 as seen by follower ?1, used after a write
/// so the toggle reports authoritative counts. The counts are the
/// trigger-maintained `user_metadata` columns (ADR-0055).
const SELECT_FOLLOW_DETAIL: &str = "\
SELECT EXISTS (SELECT 1
               FROM user_follows f
               WHERE f.follower_id = ?1 AND f.followee_id = u.id) AS following,
       COALESCE(m.follower_counts, 0) AS follower_count,
       COALESCE(m.following_user_counts, 0) AS following_count
FROM users u
LEFT JOIN user_metadata m ON m.user_id = u.id
WHERE u.id = ?2";

/// A row of the `users` table joined with the profile follow counters.
#[derive(Deserialize)]
struct UserRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    user_id: Uuid,
    display_name: String,
    avatar_url: Option<String>,
    created_at: i64,
    follower_count: i64,
    following_count: i64,
    following_organization_count: i64,
    following: i64,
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
    follower_count: i64,
    following_count: i64,
    following_organization_count: i64,
    following: bool,
    organizations: Vec<ProfileOrganization>,
    starred_repositories: Vec<ProfileRepository>,
}

/// Whether an account row exists, as reported by [`SELECT_USER_EXISTS`].
#[derive(Deserialize)]
struct UserExistsRow {
    exists_flag: i64,
}

/// One public account in a following or follower listing.
#[derive(Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct FollowUserRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    user_id: Uuid,
    display_name: String,
    avatar_url: Option<String>,
}

/// The state a follow toggle reports back, so the button and counts update
/// without a second read.
#[derive(Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct FollowState {
    following: bool,
    follower_count: i64,
    following_count: i64,
}

#[derive(Deserialize)]
struct FollowDetailRow {
    following: i64,
    follower_count: i64,
    following_count: i64,
}

impl From<FollowDetailRow> for FollowState {
    fn from(row: FollowDetailRow) -> Self {
        Self {
            following: row.following != 0,
            follower_count: row.follower_count,
            following_count: row.following_count,
        }
    }
}

/// `GET /v1/users/:id`: public profile detail. An unknown or malformed id
/// answers 404 so the site can render one not-found state.
pub async fn detail(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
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
    let viewer_id = auth::current_user_id(&request, &ctx.env, &db).await?;
    console_log!("GET /v1/users/{user_id}: viewer={viewer_id:?}");

    match find_profile(&db, &user_id, viewer_id.as_ref()).await {
        Ok(Some(profile)) => viewer_json(&profile),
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
    viewer_id: Option<&Uuid>,
) -> std::result::Result<Option<UserProfile>, ApiError> {
    let id = D1Type::Blob(user_id.as_bytes());
    let viewer = viewer_id.map_or(D1Type::Null, |viewer| D1Type::Blob(viewer.as_bytes()));
    let profile = db
        .prepare(SELECT_PROFILE)
        .bind_refs(&[D1Type::Blob(user_id.as_bytes()), viewer])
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
    let [profile, organizations, stars] =
        <[worker::D1Result; 3]>::try_from(results).map_err(|_| storage_failure())?;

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
        follower_count: profile.follower_count,
        following_count: profile.following_count,
        following_organization_count: profile.following_organization_count,
        following: profile.following != 0,
        organizations: organizations
            .results::<ProfileOrganization>()
            .map_err(storage_error)?,
        starred_repositories: stars
            .results::<ProfileRepository>()
            .map_err(storage_error)?,
    }))
}

/// `GET /v1/users/:id/following`: public profiles of the accounts the user
/// follows, in display-name order.
pub async fn following(_: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    list_follows(ctx, SELECT_FOLLOWING, "following").await
}

/// `GET /v1/users/:id/followers`: public profiles of the accounts following
/// the user, in display-name order.
pub async fn followers(_: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    list_follows(ctx, SELECT_FOLLOWERS, "followers").await
}

/// `GET /v1/users/:id/following/organizations`: public names of the
/// organizations the user follows, in name order.
pub async fn following_organizations(
    _: Request,
    ctx: RouteContext<AllowedOrigin>,
) -> Result<Response> {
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
    console_log!("GET /v1/users/{user_id}/following/organizations");
    match user_exists(&db, &user_id).await {
        Ok(true) => {}
        Ok(false) => return user_not_found(&raw).respond(404),
        Err(err) => return err.respond(500),
    }
    match list_following_organizations(&db, &user_id).await {
        Ok(organizations) => Response::from_json(&organizations),
        Err(err) => err.respond(500),
    }
}

async fn list_follows(
    ctx: RouteContext<AllowedOrigin>,
    query: &'static str,
    direction: &str,
) -> Result<Response> {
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
    console_log!("GET /v1/users/{user_id}/{direction}");
    match user_exists(&db, &user_id).await {
        Ok(true) => {}
        Ok(false) => return user_not_found(&raw).respond(404),
        Err(err) => return err.respond(500),
    }
    match list_follow_users(&db, query, &user_id).await {
        Ok(users) => Response::from_json(&users),
        Err(err) => err.respond(500),
    }
}

async fn user_exists(db: &D1Database, user_id: &Uuid) -> std::result::Result<bool, ApiError> {
    let row: Option<UserExistsRow> = db
        .prepare(SELECT_USER_EXISTS)
        .bind_refs(&[D1Type::Blob(user_id.as_bytes())])
        .map_err(storage_error)?
        .first(None)
        .await
        .map_err(storage_error)?;
    Ok(row.is_some_and(|row| row.exists_flag != 0))
}

async fn list_follow_users(
    db: &D1Database,
    query: &'static str,
    user_id: &Uuid,
) -> std::result::Result<Vec<FollowUserRow>, ApiError> {
    db.prepare(query)
        .bind_refs(&[D1Type::Blob(user_id.as_bytes())])
        .map_err(storage_error)?
        .all()
        .await
        .map_err(storage_error)?
        .results::<FollowUserRow>()
        .map_err(storage_error)
}

async fn list_following_organizations(
    db: &D1Database,
    user_id: &Uuid,
) -> std::result::Result<Vec<ProfileOrganization>, ApiError> {
    db.prepare(SELECT_FOLLOWING_ORGANIZATIONS)
        .bind_refs(&[D1Type::Blob(user_id.as_bytes())])
        .map_err(storage_error)?
        .all()
        .await
        .map_err(storage_error)?
        .results::<ProfileOrganization>()
        .map_err(storage_error)
}

/// `POST /v1/users/:id/follow`: follow the account. The database primary key
/// makes a repeat call idempotent.
pub async fn follow(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    set_follow(request, ctx, true).await
}

/// `DELETE /v1/users/:id/follow`: stop following the account. Removing an
/// absent follow is a successful no-op.
pub async fn unfollow(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    set_follow(request, ctx, false).await
}

async fn set_follow(
    request: Request,
    ctx: RouteContext<AllowedOrigin>,
    following: bool,
) -> Result<Response> {
    if !origin::csrf_allows(&request, &ctx.data)? {
        return ApiError::invalid_origin().respond(403);
    }
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(viewer_id) = auth::current_user_id(&request, &ctx.env, &db).await? else {
        return unauthorized().respond(401);
    };
    let Some(raw) = ctx.param("id").cloned() else {
        return user_not_found("").respond(404);
    };
    let Ok(target_id) = Uuid::parse_str(raw.trim()) else {
        return user_not_found(&raw).respond(404);
    };
    if target_id == viewer_id {
        return self_follow().respond(422);
    }
    console_log!("follow {target_id}: user={viewer_id} following={following}");

    match toggle_follow(&db, &viewer_id, &target_id, following).await {
        Ok(Some(state)) => Response::from_json(&state),
        Ok(None) => user_not_found(&raw).respond(404),
        Err(err) => err.respond(500),
    }
}

/// Run the follow write and the authoritative detail read in one D1 batch
/// (an implicit write transaction), so the response reports the post-write
/// state and a failed read can never leave a committed write behind a 500.
/// Both statements bind `[follower, followee]`; the write resolves the target
/// by existence guard, so a missing account writes nothing and the empty
/// detail read yields `None` (the handler's 404).
async fn toggle_follow(
    db: &D1Database,
    follower_id: &Uuid,
    followee_id: &Uuid,
    following: bool,
) -> std::result::Result<Option<FollowState>, ApiError> {
    let binds = [
        D1Type::Blob(follower_id.as_bytes()),
        D1Type::Blob(followee_id.as_bytes()),
    ];
    let write = db
        .prepare(if following {
            INSERT_FOLLOW
        } else {
            DELETE_FOLLOW
        })
        .bind_refs(&binds)
        .map_err(storage_error)?;
    let select = db
        .prepare(SELECT_FOLLOW_DETAIL)
        .bind_refs(&binds)
        .map_err(storage_error)?;
    let results = db.batch(vec![write, select]).await.map_err(storage_error)?;
    let [_written, selected] =
        <[worker::D1Result; 2]>::try_from(results).map_err(|_| storage_failure())?;
    let row = selected
        .results::<FollowDetailRow>()
        .map_err(storage_error)?
        .into_iter()
        .next();
    Ok(row.map(FollowState::from))
}

fn unauthorized() -> ApiError {
    ApiError {
        code: "unauthorized",
        message: "sign-in is required".to_owned(),
    }
}

fn self_follow() -> ApiError {
    ApiError {
        code: "self_follow",
        message: "an account cannot follow itself".to_owned(),
    }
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

fn storage_failure() -> ApiError {
    storage_error("D1 batch returned an unexpected result count")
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
            follower_count: 2,
            following_count: 3,
            following_organization_count: 1,
            following: true,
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
            r#"{"id":"00000000-0000-0000-0000-000000000001","displayName":"topi","avatarUrl":null,"createdAt":"1970-01-01T00:00:00Z","followerCount":2,"followingCount":3,"followingOrganizationCount":1,"following":true,"organizations":[{"name":"my-org"}],"starredRepositories":[{"organization":"my-org","name":"my-project","description":"held"}]}"#
        );
    }

    #[test]
    fn reads_the_profile_row() {
        let row: UserRow = serde_json::from_str(
            r#"{"user_id":[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16],"display_name":"topi","avatar_url":null,"created_at":1700000000000,"follower_count":2,"following_count":3,"following_organization_count":1,"following":1}"#,
        )
        .unwrap();
        assert_eq!(
            row.user_id,
            Uuid::from_bytes([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16])
        );
        assert_eq!(row.display_name, "topi");
        assert_eq!(row.avatar_url, None);
        assert_eq!(row.created_at, 1_700_000_000_000);
        assert_eq!(row.follower_count, 2);
        assert_eq!(row.following_count, 3);
        assert_eq!(row.following_organization_count, 1);
        assert_eq!(row.following, 1);
    }

    #[test]
    fn renders_follow_state_and_users() {
        let state = FollowState {
            following: true,
            follower_count: 4,
            following_count: 2,
        };
        assert_eq!(
            serde_json::to_string(&state).unwrap(),
            r#"{"following":true,"followerCount":4,"followingCount":2}"#
        );

        let row: FollowUserRow = serde_json::from_str(
            r#"{"user_id":[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16],"display_name":"topi","avatar_url":null}"#,
        )
        .unwrap();
        assert_eq!(
            row.user_id,
            Uuid::from_bytes([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16])
        );
        assert_eq!(
            serde_json::to_string(&row).unwrap(),
            r#"{"userId":"01020304-0506-0708-090a-0b0c0d0e0f10","displayName":"topi","avatarUrl":null}"#
        );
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

    async fn follow_edge(pool: &SqlitePool, follower: &Uuid, followee: &Uuid) {
        sqlx::query(INSERT_FOLLOW)
            .bind(follower.as_bytes().to_vec())
            .bind(followee.as_bytes().to_vec())
            .execute(pool)
            .await
            .unwrap();
    }

    async fn follow_organization(pool: &SqlitePool, user: &Uuid, organization: &Uuid) {
        sqlx::query("INSERT INTO organization_follows (user_id, organization_id) VALUES (?, ?)")
            .bind(user.as_bytes().to_vec())
            .bind(organization.as_bytes().to_vec())
            .execute(pool)
            .await
            .unwrap();
    }

    async fn follow_rows(pool: &SqlitePool) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM user_follows")
            .fetch_one(pool)
            .await
            .unwrap()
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
            .bind(Option::<Vec<u8>>::None)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(row.try_get::<String, _>("display_name").unwrap(), "topi");
        assert_eq!(
            row.try_get::<i64, _>("created_at").unwrap(),
            1_700_000_000_000
        );
        assert_eq!(row.try_get::<i64, _>("follower_count").unwrap(), 0);
        assert_eq!(row.try_get::<i64, _>("following_count").unwrap(), 0);
        assert_eq!(
            row.try_get::<i64, _>("following_organization_count")
                .unwrap(),
            0
        );
        assert_eq!(row.try_get::<i64, _>("following").unwrap(), 0);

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
    async fn profile_carries_follow_counts_and_viewer_state() {
        let pool = test_support::pool().await;
        let topi = Uuid::now_v7();
        let alice = Uuid::now_v7();
        let bob = Uuid::now_v7();
        let carol = Uuid::now_v7();
        test_support::seed_user(&pool, &topi, "topi").await;
        test_support::seed_user(&pool, &alice, "alice").await;
        test_support::seed_user(&pool, &bob, "bob").await;
        test_support::seed_user(&pool, &carol, "carol").await;

        follow_edge(&pool, &alice, &topi).await;
        follow_edge(&pool, &bob, &topi).await;
        follow_edge(&pool, &topi, &alice).await;

        let anonymous = sqlx::query(SELECT_PROFILE)
            .bind(topi.as_bytes().to_vec())
            .bind(Option::<Vec<u8>>::None)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(anonymous.try_get::<i64, _>("follower_count").unwrap(), 2);
        assert_eq!(anonymous.try_get::<i64, _>("following_count").unwrap(), 1);
        assert_eq!(anonymous.try_get::<i64, _>("following").unwrap(), 0);

        let viewer = sqlx::query(SELECT_PROFILE)
            .bind(topi.as_bytes().to_vec())
            .bind(alice.as_bytes().to_vec())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(viewer.try_get::<i64, _>("follower_count").unwrap(), 2);
        assert_eq!(viewer.try_get::<i64, _>("following_count").unwrap(), 1);
        assert_eq!(viewer.try_get::<i64, _>("following").unwrap(), 1);

        let non_follower = sqlx::query(SELECT_PROFILE)
            .bind(topi.as_bytes().to_vec())
            .bind(carol.as_bytes().to_vec())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(non_follower.try_get::<i64, _>("following").unwrap(), 0);
    }

    #[tokio::test]
    async fn follow_edges_are_unique_per_pair_and_cascade() {
        let pool = test_support::pool().await;
        let alice = Uuid::now_v7();
        let bob = Uuid::now_v7();
        test_support::seed_user(&pool, &alice, "alice").await;
        test_support::seed_user(&pool, &bob, "bob").await;

        follow_edge(&pool, &alice, &bob).await;
        follow_edge(&pool, &alice, &bob).await;
        assert_eq!(follow_rows(&pool).await, 1);

        // A missing target writes nothing instead of tripping the foreign key.
        let missing = Uuid::now_v7();
        follow_edge(&pool, &alice, &missing).await;
        assert_eq!(follow_rows(&pool).await, 1);

        // Self-follows are a no-op through the write query and refused by the
        // table CHECK when inserted directly.
        follow_edge(&pool, &alice, &alice).await;
        assert_eq!(follow_rows(&pool).await, 1);
        let self_insert =
            sqlx::query("INSERT INTO user_follows (follower_id, followee_id) VALUES (?, ?)")
                .bind(alice.as_bytes().to_vec())
                .bind(alice.as_bytes().to_vec())
                .execute(&pool)
                .await;
        assert!(self_insert.is_err());

        let state = sqlx::query(SELECT_FOLLOW_DETAIL)
            .bind(alice.as_bytes().to_vec())
            .bind(bob.as_bytes().to_vec())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(state.try_get::<i64, _>("following").unwrap(), 1);
        assert_eq!(state.try_get::<i64, _>("follower_count").unwrap(), 1);
        assert_eq!(state.try_get::<i64, _>("following_count").unwrap(), 0);

        let missing_detail = sqlx::query(SELECT_FOLLOW_DETAIL)
            .bind(alice.as_bytes().to_vec())
            .bind(missing.as_bytes().to_vec())
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert!(missing_detail.is_none());

        for _ in 0..2 {
            sqlx::query(DELETE_FOLLOW)
                .bind(alice.as_bytes().to_vec())
                .bind(bob.as_bytes().to_vec())
                .execute(&pool)
                .await
                .unwrap();
        }
        assert_eq!(follow_rows(&pool).await, 0);

        follow_edge(&pool, &alice, &bob).await;
        sqlx::query("DELETE FROM users WHERE id = ?")
            .bind(bob.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(follow_rows(&pool).await, 0, "account deletes cascade");
    }

    #[tokio::test]
    async fn lists_following_and_followers_in_name_order() {
        let pool = test_support::pool().await;
        let topi = Uuid::now_v7();
        let alice = Uuid::now_v7();
        let bob = Uuid::now_v7();
        let carol = Uuid::now_v7();
        test_support::seed_user(&pool, &topi, "topi").await;
        test_support::seed_user(&pool, &alice, "alice").await;
        test_support::seed_user(&pool, &bob, "bob").await;
        test_support::seed_user(&pool, &carol, "carol").await;
        sqlx::query("UPDATE users SET avatar_url = ? WHERE id = ?")
            .bind("https://example.com/alice.png")
            .bind(alice.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();

        // topi follows carol and alice; bob and carol follow topi.
        follow_edge(&pool, &topi, &carol).await;
        follow_edge(&pool, &topi, &alice).await;
        follow_edge(&pool, &bob, &topi).await;
        follow_edge(&pool, &carol, &topi).await;

        let following = sqlx::query(SELECT_FOLLOWING)
            .bind(topi.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        let names: Vec<String> = following
            .iter()
            .map(|row| row.try_get::<String, _>("display_name").unwrap())
            .collect();
        assert_eq!(names, ["alice", "carol"]);
        assert_eq!(
            following[0]
                .try_get::<Option<String>, _>("avatar_url")
                .unwrap(),
            Some("https://example.com/alice.png".to_owned())
        );

        let followers = sqlx::query(SELECT_FOLLOWERS)
            .bind(topi.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        let names: Vec<String> = followers
            .iter()
            .map(|row| row.try_get::<String, _>("display_name").unwrap())
            .collect();
        assert_eq!(names, ["bob", "carol"]);

        // Existing accounts without edges answer empty lists; the handler's
        // existence read is what turns a missing account into 404.
        let empty = sqlx::query(SELECT_FOLLOWING)
            .bind(alice.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(empty.is_empty());
        let missing = Uuid::now_v7();
        let missing = sqlx::query(SELECT_FOLLOWING)
            .bind(missing.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(missing.is_empty());
    }

    #[tokio::test]
    async fn profile_and_listing_include_followed_organizations() {
        let pool = test_support::pool().await;
        let topi = Uuid::now_v7();
        let other = Uuid::now_v7();
        test_support::seed_user(&pool, &topi, "topi").await;
        test_support::seed_user(&pool, &other, "other").await;
        let zeta = Uuid::now_v7();
        let alpha = Uuid::now_v7();
        test_support::seed_organization(&pool, &zeta, "zeta").await;
        test_support::seed_organization(&pool, &alpha, "alpha").await;
        follow_organization(&pool, &topi, &zeta).await;
        follow_organization(&pool, &topi, &alpha).await;
        follow_organization(&pool, &other, &zeta).await;

        let row = sqlx::query(SELECT_PROFILE)
            .bind(topi.as_bytes().to_vec())
            .bind(Option::<Vec<u8>>::None)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            row.try_get::<i64, _>("following_organization_count")
                .unwrap(),
            2
        );

        let organizations = sqlx::query(SELECT_FOLLOWING_ORGANIZATIONS)
            .bind(topi.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        let names: Vec<String> = organizations
            .iter()
            .map(|row| row.try_get::<String, _>("name").unwrap())
            .collect();
        assert_eq!(names, ["alpha", "zeta"]);

        let empty = sqlx::query(SELECT_FOLLOWING_ORGANIZATIONS)
            .bind(Uuid::now_v7().as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(empty.is_empty());
    }

    #[tokio::test]
    async fn an_unknown_or_deleted_account_has_no_profile() {
        let pool = test_support::pool().await;
        let missing = Uuid::now_v7();
        let row = sqlx::query(SELECT_PROFILE)
            .bind(missing.as_bytes().to_vec())
            .bind(Option::<Vec<u8>>::None)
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
