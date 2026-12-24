//! Organization endpoints under `/v1/organizations`.
//!
//! An organization is the namespace a repository address starts with
//! (`organization/name`). Its id is an immutable UUID v7 stored as a
//! 16-byte BLOB; the unique name is the wire-facing identifier. Creating an
//! organization also records the signed-in creator as a member, so the
//! repository form can offer exactly the organizations the user belongs to
//! and members can manage membership from the settings page. Members can
//! also upload, replace, or remove the organization's avatar; the image is
//! stored as a BLOB in D1 and capped at 2 MiB.

use sekai_util::RepoName;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::{D1Type, Request, Response, Result, RouteContext, console_error, console_log};

use super::DB_BINDING;
use super::auth;
use super::viewer_json;
use crate::error::ApiError;
use crate::origin::{self, AllowedOrigin};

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
const INSERT_CREATOR_MEMBER: &str = "\
INSERT INTO organization_members (organization_id, user_id)
SELECT ?1, ?2
WHERE EXISTS (SELECT 1 FROM organizations WHERE id = ?1)";

const SELECT_ORGANIZATIONS: &str = "\
SELECT o.name
FROM organizations o
JOIN organization_members m ON m.organization_id = o.id
WHERE m.user_id = ?1
ORDER BY o.name";

/// Resolve one organization by its public name for existence checks.
const SELECT_ORGANIZATION: &str = "SELECT name FROM organizations WHERE name = ?1";

/// The public organization detail row. `?1` is the organization name and
/// `?2` the viewer (or NULL when anonymous), whose follow state fills
/// `following`. The follower count comes from the trigger-maintained
/// `organization_metadata` row (ADR-0055, ADR-0057). The left join onto
/// `organization_avatars` exposes only the cache-busting version; the 2 MiB
/// image bytes are never selected here.
const SELECT_ORGANIZATION_DETAIL: &str = "\
SELECT o.name, a.version,
       COALESCE(m.follower_counts, 0) AS follower_count,
       EXISTS (SELECT 1
               FROM organization_follows f
               WHERE f.organization_id = o.id AND f.user_id = ?2) AS following
FROM organizations o
LEFT JOIN organization_avatars a ON a.organization_id = o.id
LEFT JOIN organization_metadata m ON m.organization_id = o.id
WHERE o.name = ?1";

/// The public avatar image row, addressed by the organization's wire name.
const SELECT_ORGANIZATION_AVATAR: &str = "\
SELECT a.content_type, a.data, a.version
FROM organization_avatars a
JOIN organizations o ON o.id = a.organization_id
WHERE o.name = ?1";

/// Store a new avatar or replace the existing one. The version is a fresh
/// UUID v7 per upload, so even deleting and re-uploading never reuses a URL.
const UPSERT_ORGANIZATION_AVATAR: &str = "\
INSERT INTO organization_avatars (organization_id, content_type, data, version)
VALUES (?1, ?2, ?3, ?4)
ON CONFLICT (organization_id) DO UPDATE SET
    content_type = excluded.content_type,
    data = excluded.data,
    version = excluded.version";

const DELETE_ORGANIZATION_AVATAR: &str = "\
DELETE FROM organization_avatars
WHERE organization_id = ?1";

/// Maximum accepted organization avatar size in bytes (2 MiB). Mirrored by
/// the `organization_avatars` CHECK constraint and the site's file picker.
const MAX_AVATAR_BYTES: usize = 2 * 1024 * 1024;

/// Raster image types accepted for organization avatars. SVG is excluded so
/// a stored avatar can never carry active content.
const AVATAR_CONTENT_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// Public accounts following one organization, in display-name order.
const SELECT_ORGANIZATION_FOLLOWERS: &str = "\
SELECT u.id AS user_id, u.display_name, u.avatar_url
FROM organization_follows f
JOIN users u ON u.id = f.user_id
JOIN organizations o ON o.id = f.organization_id
WHERE o.name = ?1
ORDER BY u.display_name, u.id";

/// Follow the organization named ?2 for user ?1. A missing organization
/// inserts nothing; the primary key makes a repeat call a no-op that leaves
/// the original timestamp intact.
const INSERT_ORGANIZATION_FOLLOW: &str = "\
INSERT INTO organization_follows (user_id, organization_id)
SELECT ?1, o.id
FROM organizations o
WHERE o.name = ?2
ON CONFLICT (user_id, organization_id) DO NOTHING";

/// Remove user ?1's follow of the organization named ?2. A missing
/// organization or absent follow deletes nothing.
const DELETE_ORGANIZATION_FOLLOW: &str = "\
DELETE FROM organization_follows
WHERE user_id = ?1
  AND organization_id = (SELECT id FROM organizations WHERE name = ?2)";

/// The organization's post-write follow state for the signed-in user ?1, used
/// after a toggle so the response reports the authoritative follower count.
const SELECT_ORGANIZATION_FOLLOW_DETAIL: &str = "\
SELECT EXISTS (SELECT 1
               FROM organization_follows f
               WHERE f.user_id = ?1 AND f.organization_id = o.id) AS following,
       COALESCE(m.follower_counts, 0) AS follower_count
FROM organizations o
LEFT JOIN organization_metadata m ON m.organization_id = o.id
WHERE o.name = ?2";

/// Public member profiles of one organization. The account id is the public
/// profile address (`/users/<id>`); provider details stay private.
const SELECT_MEMBERS: &str = "\
SELECT u.id AS user_id, u.display_name, u.avatar_url
FROM organization_members m
JOIN users u ON u.id = m.user_id
JOIN organizations o ON o.id = m.organization_id
WHERE o.name = ?1
ORDER BY u.display_name, u.id";

/// The organization id plus whether the caller belongs to it. The
/// organization is resolved first so a missing name and a non-member stay
/// distinct answers.
const SELECT_MEMBER_ACCESS: &str = "\
SELECT o.id,
       EXISTS (SELECT 1
               FROM organization_members m
               WHERE m.organization_id = o.id AND m.user_id = ?2) AS is_member
FROM organizations o
WHERE o.name = ?1";

/// Members as the settings page sees them. Unlike the public listing, this
/// carries the account id the remove button needs, so it requires a session
/// and organization membership.
const SELECT_SETTINGS_MEMBERS: &str = "\
SELECT u.id AS user_id, u.display_name, u.avatar_url
FROM organization_members m
JOIN users u ON u.id = m.user_id
WHERE m.organization_id = ?1
ORDER BY u.display_name, u.id";

/// Search accounts that are not members yet. Display names and provider
/// usernames are both matchable; the provider username is only a hint for
/// telling apart accounts with the same display name.
const SEARCH_MEMBER_CANDIDATES: &str = "\
SELECT u.id AS user_id, u.display_name, u.avatar_url,
       (SELECT i.username
        FROM identities i
        WHERE i.user_id = u.id AND i.username IS NOT NULL
        ORDER BY i.provider
        LIMIT 1) AS username
FROM users u
WHERE (u.display_name LIKE ?2 ESCAPE '\\'
       OR EXISTS (SELECT 1
                  FROM identities i2
                  WHERE i2.user_id = u.id
                    AND i2.username LIKE ?2 ESCAPE '\\'))
  AND NOT EXISTS (SELECT 1
                  FROM organization_members m
                  WHERE m.organization_id = ?1 AND m.user_id = u.id)
ORDER BY u.display_name, u.id
LIMIT 10";

const SELECT_USER_PROFILE: &str = "\
SELECT id AS user_id, display_name, avatar_url
FROM users
WHERE id = ?1";

/// Insert the member unless the row already exists. `RETURNING` reports a row
/// only when this call added the membership.
const INSERT_MEMBER: &str = "\
INSERT INTO organization_members (organization_id, user_id)
VALUES (?1, ?2)
ON CONFLICT (organization_id, user_id) DO NOTHING
RETURNING user_id AS id";

const SELECT_MEMBER: &str = "\
SELECT user_id AS id
FROM organization_members
WHERE organization_id = ?1 AND user_id = ?2";

/// Delete a member. The member-count guard keeps an organization from losing
/// its last member, which would leave nobody able to manage it. The guard
/// reads the trigger-maintained `organization_metadata` column (ADR-0055)
/// instead of aggregating the membership rows.
const DELETE_MEMBER: &str = "\
DELETE FROM organization_members
WHERE organization_id = ?1 AND user_id = ?2
  AND COALESCE((SELECT m.member_counts
                FROM organization_metadata m
                WHERE m.organization_id = ?1), 0) > 1
RETURNING user_id AS id";

/// Longest accepted member search query, in bytes.
const MAX_SEARCH_BYTES: usize = 64;

/// Shortest accepted organization name, in characters. Kept in the API
/// rather than a SQL CHECK so the rule (and any future reserved names) can
/// change without a migration.
const MIN_ORGANIZATION_NAME_CHARS: usize = 8;

/// Validate an organization name against the shared name grammar and the
/// organization-only minimum length.
pub(super) fn validate_organization_name(raw: &str) -> std::result::Result<RepoName, ApiError> {
    let name = RepoName::parse(raw).map_err(|err| ApiError {
        code: "invalid_name",
        message: format!("invalid organization: {err}"),
    })?;
    if name.as_str().chars().count() < MIN_ORGANIZATION_NAME_CHARS {
        return Err(ApiError {
            code: "invalid_name",
            message: format!(
                "invalid organization: organization name must be at least \
                 {MIN_ORGANIZATION_NAME_CHARS} characters"
            ),
        });
    }
    Ok(name)
}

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

/// The detail query row. `version` stays raw bytes through D1 decoding; the
/// handler turns a 16-byte value into the URL token.
#[derive(Deserialize)]
struct OrganizationDetailRow {
    name: String,
    version: Option<Vec<u8>>,
    follower_count: i64,
    following: i64,
}

/// `GET /v1/organizations/:name` and the avatar write responses. The avatar
/// URL carries a version query token when an avatar is stored.
#[derive(Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct OrganizationDetail {
    name: String,
    avatar_url: Option<String>,
    follower_count: i64,
    following: bool,
}

/// One stored organization avatar, as read by the public image endpoint.
#[derive(Deserialize)]
struct OrganizationAvatarRow {
    content_type: String,
    data: Vec<u8>,
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    version: Uuid,
}

/// The state an organization follow toggle reports back, so the button and
/// follower count update without a second read.
#[derive(Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct OrganizationFollowState {
    following: bool,
    follower_count: i64,
}

#[derive(Deserialize)]
struct OrganizationFollowDetailRow {
    following: i64,
    follower_count: i64,
}

impl From<OrganizationFollowDetailRow> for OrganizationFollowState {
    fn from(row: OrganizationFollowDetailRow) -> Self {
        Self {
            following: row.following != 0,
            follower_count: row.follower_count,
        }
    }
}

/// The UUID a conditional insert reports through `RETURNING id`.
#[derive(Deserialize)]
struct IdRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    id: Uuid,
}

/// One public member of an organization, as shown on the organization page.
/// `user_id` is the account's public profile address.
#[derive(Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct MemberRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    user_id: Uuid,
    display_name: String,
    avatar_url: Option<String>,
}

/// One member as the settings page sees them, including the account id the
/// remove button needs. The public member listing carries the same id for
/// profile links, but no remove control.
#[derive(Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct SettingsMemberRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    user_id: Uuid,
    display_name: String,
    avatar_url: Option<String>,
}

/// One account offered by the member search.
#[derive(Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct MemberCandidate {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    user_id: Uuid,
    display_name: String,
    avatar_url: Option<String>,
    username: Option<String>,
}

/// `POST /v1/organizations/:name/members` request body.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddMember {
    user_id: String,
}

/// Successful add and remove responses.
#[derive(Serialize)]
struct OkResponse {
    ok: bool,
}

/// The caller's relationship to the organization named in the path.
enum MemberAccess {
    Member(Uuid),
    NotMember,
    Missing,
}

/// The organization id and membership flag, as read by
/// [`SELECT_MEMBER_ACCESS`].
#[derive(Deserialize)]
struct MemberAccessRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    id: Uuid,
    is_member: i64,
}

/// The target account's public profile, read before an add.
#[derive(Deserialize)]
struct UserProfileRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    user_id: Uuid,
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
/// no repositories or members yet. A signed-in viewer also learns whether
/// they follow it, so the response is viewer-private like the user profile.
pub async fn detail(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(name) = ctx.param("name").cloned() else {
        return organization_not_found("").respond(404);
    };
    let viewer_id = auth::current_user_id(&request, &ctx.env, &db).await?;
    console_log!("GET /v1/organizations/{name}: viewer={viewer_id:?}");
    match find_organization_detail(&db, &name, viewer_id.as_ref()).await {
        Ok(Some(row)) => {
            let origin = request_origin(&request)?;
            viewer_json(&organization_detail(row, &origin))
        }
        Ok(None) => organization_not_found(&name).respond(404),
        Err(err) => err.respond(500),
    }
}

/// `GET /v1/organizations/:name/avatar`: the public avatar image. The stored
/// content type is echoed back and the response is marked immutable because
/// detail URLs carry a per-upload version token. A missing organization and
/// an organization without an avatar answer different 404 codes.
pub async fn avatar(_: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(name) = ctx.param("name").cloned() else {
        return organization_not_found("").respond(404);
    };
    console_log!("GET /v1/organizations/{name}/avatar");
    match find_organization(&db, &name).await {
        Ok(Some(_)) => {}
        Ok(None) => return organization_not_found(&name).respond(404),
        Err(err) => return err.respond(500),
    }
    match find_organization_avatar(&db, &name).await {
        Ok(Some(avatar)) => {
            let mut response = Response::from_bytes(avatar.data)?;
            let headers = response.headers_mut();
            headers.set("content-type", &avatar.content_type)?;
            headers.set("cache-control", "public, max-age=31536000, immutable")?;
            headers.set("etag", &format!("\"{}\"", avatar.version))?;
            headers.set("x-content-type-options", "nosniff")?;
            Ok(response)
        }
        Ok(None) => avatar_not_found(&name).respond(404),
        Err(err) => err.respond(500),
    }
}

/// `POST /v1/organizations/:name/avatar`: upload or replace the avatar.
/// Any member may change it. The body is the raw image blob, capped at
/// [`MAX_AVATAR_BYTES`], with its media type in `Content-Type`.
pub async fn update_avatar(
    mut request: Request,
    ctx: RouteContext<AllowedOrigin>,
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
    let Some(name) = ctx.param("name").cloned() else {
        return organization_not_found("").respond(404);
    };
    let organization_id = match member_access(&db, &name, &user_id).await {
        Ok(MemberAccess::Member(id)) => id,
        Ok(MemberAccess::NotMember) => return not_organization_member(&name).respond(403),
        Ok(MemberAccess::Missing) => return organization_not_found(&name).respond(404),
        Err(err) => return err.respond(500),
    };
    let Some(content_type) = request
        .headers()
        .get("content-type")?
        .as_deref()
        .and_then(normalize_avatar_content_type)
    else {
        return unsupported_avatar_type().respond(415);
    };
    if let Some(length) = request.headers().get("content-length")?
        && length
            .trim()
            .parse::<usize>()
            .is_ok_and(|length| length > MAX_AVATAR_BYTES)
    {
        return avatar_too_large().respond(413);
    }
    let bytes = match request.bytes().await {
        Ok(bytes) => bytes,
        Err(err) => {
            return ApiError {
                code: "bad_request",
                message: format!("could not read the avatar image: {err}"),
            }
            .respond(400);
        }
    };
    if bytes.is_empty() {
        return invalid_avatar("the avatar image is empty").respond(422);
    }
    if bytes.len() > MAX_AVATAR_BYTES {
        return avatar_too_large().respond(413);
    }
    console_log!(
        "POST /v1/organizations/{name}/avatar: user={user_id} content_type={content_type} bytes={}",
        bytes.len()
    );

    let version = Uuid::now_v7();
    if let Err(err) =
        save_organization_avatar(&db, &organization_id, content_type, &bytes, &version).await
    {
        return err.respond(500);
    }
    match find_organization_detail(&db, &name, Some(&user_id)).await {
        Ok(Some(row)) => {
            let origin = request_origin(&request)?;
            Response::from_json(&organization_detail(row, &origin))
        }
        Ok(None) => organization_not_found(&name).respond(404),
        Err(err) => err.respond(500),
    }
}

/// `DELETE /v1/organizations/:name/avatar`: remove the avatar. Any member
/// may do this; removing an absent avatar is a successful no-op.
pub async fn delete_avatar(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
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
    let Some(name) = ctx.param("name").cloned() else {
        return organization_not_found("").respond(404);
    };
    let organization_id = match member_access(&db, &name, &user_id).await {
        Ok(MemberAccess::Member(id)) => id,
        Ok(MemberAccess::NotMember) => return not_organization_member(&name).respond(403),
        Ok(MemberAccess::Missing) => return organization_not_found(&name).respond(404),
        Err(err) => return err.respond(500),
    };
    console_log!("DELETE /v1/organizations/{name}/avatar: user={user_id}");
    if let Err(err) = clear_organization_avatar(&db, &organization_id).await {
        return err.respond(500);
    }
    match find_organization_detail(&db, &name, Some(&user_id)).await {
        Ok(Some(row)) => {
            let origin = request_origin(&request)?;
            Response::from_json(&organization_detail(row, &origin))
        }
        Ok(None) => organization_not_found(&name).respond(404),
        Err(err) => err.respond(500),
    }
}

/// The request's worker origin, used to build the absolute public avatar URL.
fn request_origin(request: &Request) -> Result<String> {
    Ok(request.url()?.origin().ascii_serialization())
}

/// Build the public detail from its query row, turning a 16-byte version
/// into the versioned absolute avatar URL.
fn organization_detail(row: OrganizationDetailRow, origin: &str) -> OrganizationDetail {
    let version = row
        .version
        .as_deref()
        .and_then(|bytes| Uuid::from_slice(bytes).ok());
    OrganizationDetail {
        avatar_url: version.map(|version| organization_avatar_url(origin, &row.name, version)),
        name: row.name,
        follower_count: row.follower_count,
        following: row.following != 0,
    }
}

fn organization_avatar_url(origin: &str, name: &str, version: Uuid) -> String {
    format!("{origin}/v1/organizations/{name}/avatar?v={version}")
}

/// Accept a media type header with optional parameters, comparing the
/// essence case-insensitively against the allowed raster types.
fn normalize_avatar_content_type(raw: &str) -> Option<&'static str> {
    let essence = raw.split(';').next()?.trim();
    AVATAR_CONTENT_TYPES
        .into_iter()
        .find(|allowed| allowed.eq_ignore_ascii_case(essence))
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

/// `GET /v1/organizations/:name/followers`: public follower profiles, in
/// display-name order. The organization is resolved first so an empty list
/// stays a valid answer only for an existing organization.
pub async fn followers(_: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(name) = ctx.param("name").cloned() else {
        return organization_not_found("").respond(404);
    };
    console_log!("GET /v1/organizations/{name}/followers");
    match find_organization(&db, &name).await {
        Ok(Some(_)) => {}
        Ok(None) => return organization_not_found(&name).respond(404),
        Err(err) => return err.respond(500),
    }
    match list_followers(&db, &name).await {
        Ok(followers) => Response::from_json(&followers),
        Err(err) => err.respond(500),
    }
}

/// `POST /v1/organizations/:name/follow`: follow the organization. The
/// composite primary key makes a repeat call idempotent.
pub async fn follow(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    set_follow(request, ctx, true).await
}

/// `DELETE /v1/organizations/:name/follow`: stop following the organization.
/// Removing an absent follow is a successful no-op.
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
    let Some(user_id) = auth::current_user_id(&request, &ctx.env, &db).await? else {
        return unauthorized().respond(401);
    };
    let Some(name) = ctx.param("name").cloned() else {
        return organization_not_found("").respond(404);
    };
    console_log!("follow organization {name}: user={user_id} following={following}");

    match toggle_follow(&db, &user_id, &name, following).await {
        Ok(Some(state)) => Response::from_json(&state),
        Ok(None) => organization_not_found(&name).respond(404),
        Err(err) => err.respond(500),
    }
}

/// Run the organization follow write and the authoritative detail read in one
/// D1 batch (an implicit write transaction), so the response reports the
/// post-write state and a failed read can never leave a committed write
/// behind a 500. The write resolves the organization name inside the
/// statement, so a missing organization writes nothing and the empty read
/// yields `None` (the handler's 404).
async fn toggle_follow(
    db: &worker::D1Database,
    user_id: &Uuid,
    name: &str,
    following: bool,
) -> std::result::Result<Option<OrganizationFollowState>, ApiError> {
    let binds = [D1Type::Blob(user_id.as_bytes()), D1Type::Text(name)];
    let write = db
        .prepare(if following {
            INSERT_ORGANIZATION_FOLLOW
        } else {
            DELETE_ORGANIZATION_FOLLOW
        })
        .bind_refs(&binds)
        .map_err(storage_error)?;
    let select = db
        .prepare(SELECT_ORGANIZATION_FOLLOW_DETAIL)
        .bind_refs(&binds)
        .map_err(storage_error)?;
    let results = db.batch(vec![write, select]).await.map_err(storage_error)?;
    let [_written, selected] = <[worker::D1Result; 2]>::try_from(results)
        .map_err(|_| storage_error("D1 batch returned an unexpected result count"))?;
    let row = selected
        .results::<OrganizationFollowDetailRow>()
        .map_err(storage_error)?
        .into_iter()
        .next();
    Ok(row.map(OrganizationFollowState::from))
}

/// `GET /v1/organizations/:name/settings/members`: the members with their
/// account ids. Requires a session and membership; every member can manage
/// the list.
pub async fn settings_members(
    request: Request,
    ctx: RouteContext<AllowedOrigin>,
) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(user_id) = auth::current_user_id(&request, &ctx.env, &db).await? else {
        return unauthorized().respond(401);
    };
    let Some(name) = ctx.param("name").cloned() else {
        return organization_not_found("").respond(404);
    };
    console_log!("GET /v1/organizations/{name}/settings/members: user={user_id}");
    let organization_id = match member_access(&db, &name, &user_id).await {
        Ok(MemberAccess::Member(id)) => id,
        Ok(MemberAccess::NotMember) => return not_organization_member(&name).respond(403),
        Ok(MemberAccess::Missing) => return organization_not_found(&name).respond(404),
        Err(err) => return err.respond(500),
    };
    match list_settings_members(&db, &organization_id).await {
        Ok(members) => Response::from_json(&members),
        Err(err) => err.respond(500),
    }
}

/// `GET /v1/organizations/:name/settings/members/search?query=...`: accounts
/// that can still be added. Members only.
pub async fn search_members(
    request: Request,
    ctx: RouteContext<AllowedOrigin>,
) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(user_id) = auth::current_user_id(&request, &ctx.env, &db).await? else {
        return unauthorized().respond(401);
    };
    let Some(name) = ctx.param("name").cloned() else {
        return organization_not_found("").respond(404);
    };
    let organization_id = match member_access(&db, &name, &user_id).await {
        Ok(MemberAccess::Member(id)) => id,
        Ok(MemberAccess::NotMember) => return not_organization_member(&name).respond(403),
        Ok(MemberAccess::Missing) => return organization_not_found(&name).respond(404),
        Err(err) => return err.respond(500),
    };
    let query = request
        .url()?
        .query_pairs()
        .find_map(|(key, value)| (key == "query").then(|| value.into_owned()))
        .unwrap_or_default();
    let query = query.trim();
    if query.len() > MAX_SEARCH_BYTES {
        return invalid_query(MAX_SEARCH_BYTES).respond(422);
    }
    if query.is_empty() {
        return Response::from_json(&Vec::<MemberCandidate>::new());
    }
    console_log!("GET /v1/organizations/{name}/settings/members/search: user={user_id}");

    let pattern = search_pattern(query);
    match search_candidates(&db, &organization_id, &pattern).await {
        Ok(candidates) => Response::from_json(&candidates),
        Err(err) => err.respond(500),
    }
}

/// `POST /v1/organizations/:name/members`: add an account to the
/// organization. The caller and the target must already have accounts.
pub async fn add_member(
    mut request: Request,
    ctx: RouteContext<AllowedOrigin>,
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
    let Some(name) = ctx.param("name").cloned() else {
        return organization_not_found("").respond(404);
    };
    let organization_id = match member_access(&db, &name, &user_id).await {
        Ok(MemberAccess::Member(id)) => id,
        Ok(MemberAccess::NotMember) => return not_organization_member(&name).respond(403),
        Ok(MemberAccess::Missing) => return organization_not_found(&name).respond(404),
        Err(err) => return err.respond(500),
    };
    let body: AddMember = match request.json().await {
        Ok(body) => body,
        Err(err) => {
            return ApiError {
                code: "bad_request",
                message: format!("invalid JSON body: {err}"),
            }
            .respond(400);
        }
    };
    let Ok(target) = Uuid::parse_str(body.user_id.trim()) else {
        return invalid_user_id().respond(400);
    };
    console_log!("POST /v1/organizations/{name}/members: user={user_id} target={target}");

    let profile = match find_user_profile(&db, &target).await {
        Ok(Some(profile)) => profile,
        Ok(None) => return user_not_found().respond(404),
        Err(err) => return err.respond(500),
    };

    let inserted = match insert_member(&db, &organization_id, &target).await {
        Ok(inserted) => inserted,
        Err(err) => return err.respond(500),
    };
    if inserted.is_empty() {
        return already_member().respond(409);
    }

    Ok(Response::from_json(&SettingsMemberRow {
        user_id: profile.user_id,
        display_name: profile.display_name,
        avatar_url: profile.avatar_url,
    })?
    .with_status(201))
}

/// `DELETE /v1/organizations/:name/members/:user_id`: remove a member. The
/// last member cannot be removed, which keeps every organization manageable.
pub async fn remove_member(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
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
    let Some(name) = ctx.param("name").cloned() else {
        return organization_not_found("").respond(404);
    };
    let organization_id = match member_access(&db, &name, &user_id).await {
        Ok(MemberAccess::Member(id)) => id,
        Ok(MemberAccess::NotMember) => return not_organization_member(&name).respond(403),
        Ok(MemberAccess::Missing) => return organization_not_found(&name).respond(404),
        Err(err) => return err.respond(500),
    };
    let Some(target) = ctx.param("user_id").cloned() else {
        return member_not_found().respond(404);
    };
    let Ok(target) = Uuid::parse_str(target.trim()) else {
        return invalid_user_id().respond(400);
    };
    console_log!("DELETE /v1/organizations/{name}/members/{target}: user={user_id}");

    match find_member(&db, &organization_id, &target).await {
        Ok(Some(_)) => {}
        Ok(None) => return member_not_found().respond(404),
        Err(err) => return err.respond(500),
    }

    let removed = match delete_member(&db, &organization_id, &target).await {
        Ok(removed) => removed,
        Err(err) => return err.respond(500),
    };
    if removed.is_empty() {
        return last_member().respond(409);
    }

    Response::from_json(&OkResponse { ok: true })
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

async fn find_organization_detail(
    db: &worker::D1Database,
    name: &str,
    viewer_id: Option<&Uuid>,
) -> std::result::Result<Option<OrganizationDetailRow>, ApiError> {
    db.prepare(SELECT_ORGANIZATION_DETAIL)
        .bind_refs(&[
            D1Type::Text(name),
            viewer_id.map_or(D1Type::Null, |id| D1Type::Blob(id.as_bytes())),
        ])
        .map_err(storage_error)?
        .first(None)
        .await
        .map_err(storage_error)
}

async fn find_organization_avatar(
    db: &worker::D1Database,
    name: &str,
) -> std::result::Result<Option<OrganizationAvatarRow>, ApiError> {
    db.prepare(SELECT_ORGANIZATION_AVATAR)
        .bind_refs(&[D1Type::Text(name)])
        .map_err(storage_error)?
        .first(None)
        .await
        .map_err(storage_error)
}

async fn save_organization_avatar(
    db: &worker::D1Database,
    organization_id: &Uuid,
    content_type: &str,
    data: &[u8],
    version: &Uuid,
) -> std::result::Result<(), ApiError> {
    db.prepare(UPSERT_ORGANIZATION_AVATAR)
        .bind_refs(&[
            D1Type::Blob(organization_id.as_bytes()),
            D1Type::Text(content_type),
            D1Type::Blob(data),
            D1Type::Blob(version.as_bytes()),
        ])
        .map_err(storage_error)?
        .run()
        .await
        .map_err(storage_error)?;
    Ok(())
}

async fn clear_organization_avatar(
    db: &worker::D1Database,
    organization_id: &Uuid,
) -> std::result::Result<(), ApiError> {
    db.prepare(DELETE_ORGANIZATION_AVATAR)
        .bind_refs(&[D1Type::Blob(organization_id.as_bytes())])
        .map_err(storage_error)?
        .run()
        .await
        .map_err(storage_error)?;
    Ok(())
}

async fn list_followers(
    db: &worker::D1Database,
    name: &str,
) -> std::result::Result<Vec<MemberRow>, ApiError> {
    db.prepare(SELECT_ORGANIZATION_FOLLOWERS)
        .bind_refs(&[D1Type::Text(name)])
        .map_err(storage_error)?
        .all()
        .await
        .map_err(storage_error)?
        .results::<MemberRow>()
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

async fn list_settings_members(
    db: &worker::D1Database,
    organization_id: &Uuid,
) -> std::result::Result<Vec<SettingsMemberRow>, ApiError> {
    db.prepare(SELECT_SETTINGS_MEMBERS)
        .bind_refs(&[D1Type::Blob(organization_id.as_bytes())])
        .map_err(storage_error)?
        .all()
        .await
        .map_err(storage_error)?
        .results::<SettingsMemberRow>()
        .map_err(storage_error)
}

async fn search_candidates(
    db: &worker::D1Database,
    organization_id: &Uuid,
    pattern: &str,
) -> std::result::Result<Vec<MemberCandidate>, ApiError> {
    db.prepare(SEARCH_MEMBER_CANDIDATES)
        .bind_refs(&[
            D1Type::Blob(organization_id.as_bytes()),
            D1Type::Text(pattern),
        ])
        .map_err(storage_error)?
        .all()
        .await
        .map_err(storage_error)?
        .results::<MemberCandidate>()
        .map_err(storage_error)
}

async fn find_user_profile(
    db: &worker::D1Database,
    user_id: &Uuid,
) -> std::result::Result<Option<UserProfileRow>, ApiError> {
    db.prepare(SELECT_USER_PROFILE)
        .bind_refs(&[D1Type::Blob(user_id.as_bytes())])
        .map_err(storage_error)?
        .first(None)
        .await
        .map_err(storage_error)
}

async fn insert_member(
    db: &worker::D1Database,
    organization_id: &Uuid,
    user_id: &Uuid,
) -> std::result::Result<Vec<IdRow>, ApiError> {
    db.prepare(INSERT_MEMBER)
        .bind_refs(&[
            D1Type::Blob(organization_id.as_bytes()),
            D1Type::Blob(user_id.as_bytes()),
        ])
        .map_err(storage_error)?
        .all()
        .await
        .map_err(storage_error)?
        .results::<IdRow>()
        .map_err(storage_error)
}

async fn find_member(
    db: &worker::D1Database,
    organization_id: &Uuid,
    user_id: &Uuid,
) -> std::result::Result<Option<IdRow>, ApiError> {
    db.prepare(SELECT_MEMBER)
        .bind_refs(&[
            D1Type::Blob(organization_id.as_bytes()),
            D1Type::Blob(user_id.as_bytes()),
        ])
        .map_err(storage_error)?
        .first(None)
        .await
        .map_err(storage_error)
}

async fn delete_member(
    db: &worker::D1Database,
    organization_id: &Uuid,
    user_id: &Uuid,
) -> std::result::Result<Vec<IdRow>, ApiError> {
    db.prepare(DELETE_MEMBER)
        .bind_refs(&[
            D1Type::Blob(organization_id.as_bytes()),
            D1Type::Blob(user_id.as_bytes()),
        ])
        .map_err(storage_error)?
        .all()
        .await
        .map_err(storage_error)?
        .results::<IdRow>()
        .map_err(storage_error)
}

async fn member_access(
    db: &worker::D1Database,
    name: &str,
    user_id: &Uuid,
) -> std::result::Result<MemberAccess, ApiError> {
    let row: Option<MemberAccessRow> = db
        .prepare(SELECT_MEMBER_ACCESS)
        .bind_refs(&[D1Type::Text(name), D1Type::Blob(user_id.as_bytes())])
        .map_err(storage_error)?
        .first(None)
        .await
        .map_err(storage_error)?;
    Ok(match row {
        None => MemberAccess::Missing,
        Some(row) if row.is_member != 0 => MemberAccess::Member(row.id),
        Some(_) => MemberAccess::NotMember,
    })
}

/// Escape SQL LIKE metacharacters so a search for `100%` matches the literal
/// text instead of every display name starting with `100`.
fn search_pattern(query: &str) -> String {
    let mut pattern = String::with_capacity(query.len() + 2);
    pattern.push('%');
    for ch in query.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
}

/// Create an organization for the signed-in user. The insert and the
/// member row run in one D1 batch, so a crash cannot leave an organization
/// without its creator.
pub async fn create(mut request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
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
    let name = match validate_organization_name(&body.name) {
        Ok(name) => name,
        Err(err) => return err.respond(422),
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
        .prepare(INSERT_CREATOR_MEMBER)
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

fn not_organization_member(name: &str) -> ApiError {
    ApiError {
        code: "not_organization_member",
        message: format!("you are not a member of organization {name:?}"),
    }
}

fn user_not_found() -> ApiError {
    ApiError {
        code: "user_not_found",
        message: "the account does not exist".to_owned(),
    }
}

fn already_member() -> ApiError {
    ApiError {
        code: "already_member",
        message: "the account already belongs to this organization".to_owned(),
    }
}

fn member_not_found() -> ApiError {
    ApiError {
        code: "member_not_found",
        message: "the account is not a member of this organization".to_owned(),
    }
}

fn last_member() -> ApiError {
    ApiError {
        code: "last_member",
        message: "the last member cannot be removed".to_owned(),
    }
}

fn invalid_user_id() -> ApiError {
    ApiError {
        code: "invalid_user_id",
        message: "the account id is not a UUID".to_owned(),
    }
}

fn invalid_query(max_bytes: usize) -> ApiError {
    ApiError {
        code: "invalid_query",
        message: format!("the search query must be at most {max_bytes} bytes"),
    }
}

fn avatar_too_large() -> ApiError {
    ApiError {
        code: "avatar_too_large",
        message: format!("the avatar image must be at most {MAX_AVATAR_BYTES} bytes (2 MiB)"),
    }
}

fn unsupported_avatar_type() -> ApiError {
    ApiError {
        code: "unsupported_media_type",
        message: "the avatar must be a PNG, JPEG, GIF, or WebP image".to_owned(),
    }
}

fn invalid_avatar(message: &str) -> ApiError {
    ApiError {
        code: "invalid_avatar",
        message: message.to_owned(),
    }
}

fn avatar_not_found(name: &str) -> ApiError {
    ApiError {
        code: "avatar_not_found",
        message: format!("organization {name:?} has no avatar"),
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
    fn validates_organization_name_length() {
        assert_eq!(
            validate_organization_name("abcdefgh").unwrap().as_str(),
            "abcdefgh"
        );
        for short in ["a", "my-org", "abcdefg", "1234567"] {
            let err = validate_organization_name(short).unwrap_err();
            assert_eq!(err.code, "invalid_name");
            assert_eq!(
                err.message,
                "invalid organization: organization name must be at least 8 characters"
            );
        }
        let err = validate_organization_name("").unwrap_err();
        assert_eq!(
            err.message,
            "invalid organization: repository name is empty"
        );
        let err = validate_organization_name("ab cd").unwrap_err();
        assert_eq!(
            err.message,
            "invalid organization: repository name holds invalid character: ' '"
        );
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
    fn renders_organization_detail_and_follow_state() {
        let version = Uuid::from_u128(1);
        let detail = OrganizationDetail {
            name: "my-org".to_owned(),
            avatar_url: Some(organization_avatar_url(
                "https://worker.example",
                "my-org",
                version,
            )),
            follower_count: 4,
            following: true,
        };
        assert_eq!(
            serde_json::to_string(&detail).unwrap(),
            r#"{"name":"my-org","avatarUrl":"https://worker.example/v1/organizations/my-org/avatar?v=00000000-0000-0000-0000-000000000001","followerCount":4,"following":true}"#
        );

        let detail = OrganizationDetail {
            name: "my-org".to_owned(),
            avatar_url: None,
            follower_count: 0,
            following: false,
        };
        assert_eq!(
            serde_json::to_string(&detail).unwrap(),
            r#"{"name":"my-org","avatarUrl":null,"followerCount":0,"following":false}"#
        );

        let state = OrganizationFollowState {
            following: false,
            follower_count: 2,
        };
        assert_eq!(
            serde_json::to_string(&state).unwrap(),
            r#"{"following":false,"followerCount":2}"#
        );
    }

    #[test]
    fn accepts_only_supported_avatar_content_types() {
        assert_eq!(
            normalize_avatar_content_type("image/png"),
            Some("image/png")
        );
        assert_eq!(
            normalize_avatar_content_type(" IMAGE/JPEG ; charset=binary"),
            Some("image/jpeg")
        );
        assert_eq!(
            normalize_avatar_content_type("image/webp"),
            Some("image/webp")
        );
        assert_eq!(
            normalize_avatar_content_type("image/gif"),
            Some("image/gif")
        );
        assert_eq!(normalize_avatar_content_type("image/svg+xml"), None);
        assert_eq!(normalize_avatar_content_type("text/plain"), None);
        assert_eq!(normalize_avatar_content_type(""), None);
    }

    #[test]
    fn reads_and_renders_member_rows() {
        let member: MemberRow = serde_json::from_str(
            r#"{"user_id":[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16],"display_name":"topi","avatar_url":null}"#,
        )
        .unwrap();
        assert_eq!(
            member.user_id,
            Uuid::from_bytes([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16])
        );
        assert_eq!(member.display_name, "topi");
        assert_eq!(member.avatar_url, None);

        let members = vec![
            member,
            MemberRow {
                user_id: Uuid::from_u128(2),
                display_name: "other".to_owned(),
                avatar_url: Some("https://example.com/avatar.png".to_owned()),
            },
        ];
        assert_eq!(
            serde_json::to_string(&members).unwrap(),
            r#"[{"userId":"01020304-0506-0708-090a-0b0c0d0e0f10","displayName":"topi","avatarUrl":null},{"userId":"00000000-0000-0000-0000-000000000002","displayName":"other","avatarUrl":"https://example.com/avatar.png"}]"#
        );
    }

    #[test]
    fn reads_add_member_body_and_renders_settings_profiles() {
        let body: AddMember =
            serde_json::from_str(r#"{"userId":"0193a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b"}"#).unwrap();
        assert_eq!(body.user_id, "0193a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b");
        assert!(serde_json::from_str::<AddMember>(r#"{"user_id":"x"}"#).is_err());

        let member = SettingsMemberRow {
            user_id: Uuid::from_u128(1),
            display_name: "topi".to_owned(),
            avatar_url: None,
        };
        assert_eq!(
            serde_json::to_string(&member).unwrap(),
            r#"{"userId":"00000000-0000-0000-0000-000000000001","displayName":"topi","avatarUrl":null}"#
        );
    }

    #[test]
    fn renders_member_candidates() {
        let candidate = MemberCandidate {
            user_id: Uuid::from_u128(2),
            display_name: "alice".to_owned(),
            avatar_url: None,
            username: Some("alice".to_owned()),
        };
        assert_eq!(
            serde_json::to_string(&candidate).unwrap(),
            r#"{"userId":"00000000-0000-0000-0000-000000000002","displayName":"alice","avatarUrl":null,"username":"alice"}"#
        );
    }

    #[test]
    fn escapes_like_metacharacters_in_search_patterns() {
        assert_eq!(search_pattern("100%"), r"%100\%%");
        assert_eq!(search_pattern("a_b"), r"%a\_b%");
        assert_eq!(search_pattern(r"c:\temp"), r"%c:\\temp%");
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
        sqlx::query(INSERT_CREATOR_MEMBER)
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
        sqlx::query(INSERT_CREATOR_MEMBER)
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
        sqlx::query(INSERT_CREATOR_MEMBER)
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
    async fn resolves_organization_membership() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;
        let member = Uuid::now_v7();
        let outsider = Uuid::now_v7();
        test_support::seed_user(&pool, &member, "member").await;
        test_support::seed_user(&pool, &outsider, "outsider").await;
        sqlx::query(
            "INSERT INTO organization_members (organization_id, user_id)
             VALUES (?, ?)",
        )
        .bind(organization_id.as_bytes().to_vec())
        .bind(member.as_bytes().to_vec())
        .execute(&pool)
        .await
        .unwrap();

        let rows = sqlx::query(SELECT_MEMBER_ACCESS)
            .bind("my-org")
            .bind(member.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].try_get::<Vec<u8>, _>("id").unwrap(),
            organization_id.as_bytes().to_vec()
        );
        assert_eq!(rows[0].try_get::<i64, _>("is_member").unwrap(), 1);

        let rows = sqlx::query(SELECT_MEMBER_ACCESS)
            .bind("my-org")
            .bind(outsider.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].try_get::<i64, _>("is_member").unwrap(), 0);

        let rows = sqlx::query(SELECT_MEMBER_ACCESS)
            .bind("other")
            .bind(member.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(rows.is_empty());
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
            (&organization_id, &alice),
            (&organization_id, &topi),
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
        let members: Vec<String> = rows
            .iter()
            .map(|row| row.try_get::<String, _>("display_name").unwrap())
            .collect();
        assert_eq!(members, ["alice", "topi"]);
    }

    #[tokio::test]
    async fn settings_listing_includes_account_ids() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;

        let alpha = Uuid::now_v7();
        let beta = Uuid::now_v7();
        test_support::seed_user(&pool, &beta, "beta").await;
        test_support::seed_user(&pool, &alpha, "alpha").await;
        for user in [&beta, &alpha] {
            sqlx::query(
                "INSERT INTO organization_members (organization_id, user_id)
                 VALUES (?, ?)",
            )
            .bind(organization_id.as_bytes().to_vec())
            .bind(user.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        }

        let rows = sqlx::query(SELECT_SETTINGS_MEMBERS)
            .bind(organization_id.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        let ids: Vec<Vec<u8>> = rows
            .iter()
            .map(|row| row.try_get::<Vec<u8>, _>("user_id").unwrap())
            .collect();
        assert_eq!(ids, [alpha.as_bytes().to_vec(), beta.as_bytes().to_vec()]);
    }

    #[tokio::test]
    async fn member_search_matches_display_names_and_usernames() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;

        let alice = Uuid::now_v7();
        let bob = Uuid::now_v7();
        let member = Uuid::now_v7();
        test_support::seed_user(&pool, &alice, "Alice").await;
        test_support::seed_user(&pool, &bob, "bob").await;
        test_support::seed_user(&pool, &member, "alice-fan").await;
        test_support::seed_identity(&pool, &alice, "github", "alice-dev").await;
        test_support::seed_identity(&pool, &bob, "discord", "builder").await;
        sqlx::query(
            "INSERT INTO organization_members (organization_id, user_id)
             VALUES (?, ?)",
        )
        .bind(organization_id.as_bytes().to_vec())
        .bind(member.as_bytes().to_vec())
        .execute(&pool)
        .await
        .unwrap();

        let by_name = sqlx::query(SEARCH_MEMBER_CANDIDATES)
            .bind(organization_id.as_bytes().to_vec())
            .bind("%alice%")
            .fetch_all(&pool)
            .await
            .unwrap();
        let names: Vec<String> = by_name
            .iter()
            .map(|row| row.try_get::<String, _>("display_name").unwrap())
            .collect();
        assert_eq!(names, ["Alice"]);

        let by_username = sqlx::query(SEARCH_MEMBER_CANDIDATES)
            .bind(organization_id.as_bytes().to_vec())
            .bind("%builder%")
            .fetch_all(&pool)
            .await
            .unwrap();
        let usernames: Vec<String> = by_username
            .iter()
            .map(|row| row.try_get::<String, _>("username").unwrap())
            .collect();
        assert_eq!(usernames, ["builder"]);
    }

    #[tokio::test]
    async fn adding_a_member_returns_one_row_and_rejects_duplicates() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;
        let member = Uuid::now_v7();
        test_support::seed_user(&pool, &member, "member").await;

        let inserted = sqlx::query(INSERT_MEMBER)
            .bind(organization_id.as_bytes().to_vec())
            .bind(member.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(inserted.len(), 1);

        let duplicate = sqlx::query(INSERT_MEMBER)
            .bind(organization_id.as_bytes().to_vec())
            .bind(member.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(duplicate.is_empty());
    }

    #[tokio::test]
    async fn the_last_member_cannot_be_removed() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;
        let first = Uuid::now_v7();
        let second = Uuid::now_v7();
        test_support::seed_user(&pool, &first, "first").await;
        test_support::seed_user(&pool, &second, "second").await;
        for user in [&first, &second] {
            sqlx::query(
                "INSERT INTO organization_members (organization_id, user_id)
                 VALUES (?, ?)",
            )
            .bind(organization_id.as_bytes().to_vec())
            .bind(user.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        }

        let removed_first = sqlx::query(DELETE_MEMBER)
            .bind(organization_id.as_bytes().to_vec())
            .bind(first.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(removed_first.len(), 1);

        let removed_last = sqlx::query(DELETE_MEMBER)
            .bind(organization_id.as_bytes().to_vec())
            .bind(second.as_bytes().to_vec())
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(removed_last.is_empty());
    }

    #[tokio::test]
    async fn stores_replaces_and_deletes_an_organization_avatar() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;

        let first_version = Uuid::from_u128(1);
        sqlx::query(UPSERT_ORGANIZATION_AVATAR)
            .bind(organization_id.as_bytes().to_vec())
            .bind("image/png")
            .bind(b"first".to_vec())
            .bind(first_version.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();

        let row = sqlx::query(SELECT_ORGANIZATION_AVATAR)
            .bind("my-org")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            row.try_get::<String, _>("content_type").unwrap(),
            "image/png"
        );
        assert_eq!(row.try_get::<Vec<u8>, _>("data").unwrap(), b"first");
        assert_eq!(
            row.try_get::<Vec<u8>, _>("version").unwrap(),
            first_version.as_bytes().to_vec()
        );

        let detail = sqlx::query(SELECT_ORGANIZATION_DETAIL)
            .bind("my-org")
            .bind(Option::<Vec<u8>>::None)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            detail.try_get::<Vec<u8>, _>("version").unwrap(),
            first_version.as_bytes().to_vec()
        );

        let second_version = Uuid::from_u128(2);
        sqlx::query(UPSERT_ORGANIZATION_AVATAR)
            .bind(organization_id.as_bytes().to_vec())
            .bind("image/webp")
            .bind(b"second".to_vec())
            .bind(second_version.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        let row = sqlx::query(SELECT_ORGANIZATION_AVATAR)
            .bind("my-org")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            row.try_get::<String, _>("content_type").unwrap(),
            "image/webp"
        );
        assert_eq!(row.try_get::<Vec<u8>, _>("data").unwrap(), b"second");
        assert_eq!(
            row.try_get::<Vec<u8>, _>("version").unwrap(),
            second_version.as_bytes().to_vec()
        );

        sqlx::query(DELETE_ORGANIZATION_AVATAR)
            .bind(organization_id.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        let missing = sqlx::query(SELECT_ORGANIZATION_AVATAR)
            .bind("my-org")
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert!(missing.is_none());

        let detail = sqlx::query(SELECT_ORGANIZATION_DETAIL)
            .bind("my-org")
            .bind(Option::<Vec<u8>>::None)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(
            detail
                .try_get::<Option<Vec<u8>>, _>("version")
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn organization_avatar_constraints_hold() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;
        let version = Uuid::from_u128(1);

        let unsupported_type = sqlx::query(UPSERT_ORGANIZATION_AVATAR)
            .bind(organization_id.as_bytes().to_vec())
            .bind("image/svg+xml")
            .bind(b"<svg/>".to_vec())
            .bind(version.as_bytes().to_vec())
            .execute(&pool)
            .await;
        assert!(unsupported_type.is_err());

        let empty = sqlx::query(UPSERT_ORGANIZATION_AVATAR)
            .bind(organization_id.as_bytes().to_vec())
            .bind("image/png")
            .bind(Vec::<u8>::new())
            .bind(version.as_bytes().to_vec())
            .execute(&pool)
            .await;
        assert!(empty.is_err());

        let too_large = sqlx::query(UPSERT_ORGANIZATION_AVATAR)
            .bind(organization_id.as_bytes().to_vec())
            .bind("image/png")
            .bind(vec![0_u8; MAX_AVATAR_BYTES + 1])
            .bind(version.as_bytes().to_vec())
            .execute(&pool)
            .await;
        assert!(too_large.is_err());

        let at_limit = sqlx::query(UPSERT_ORGANIZATION_AVATAR)
            .bind(organization_id.as_bytes().to_vec())
            .bind("image/png")
            .bind(vec![0_u8; MAX_AVATAR_BYTES])
            .bind(version.as_bytes().to_vec())
            .execute(&pool)
            .await;
        assert!(at_limit.is_ok());

        sqlx::query("DELETE FROM organizations WHERE id = ?")
            .bind(organization_id.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        let remaining: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM organization_avatars WHERE organization_id = ?",
        )
        .bind(organization_id.as_bytes().to_vec())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(remaining, 0);
    }

    #[tokio::test]
    async fn reports_organization_follower_count_and_viewer_state() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;
        let alice = Uuid::now_v7();
        let bob = Uuid::now_v7();
        let carol = Uuid::now_v7();
        test_support::seed_user(&pool, &alice, "alice").await;
        test_support::seed_user(&pool, &bob, "bob").await;
        test_support::seed_user(&pool, &carol, "carol").await;

        for user in [&alice, &bob, &alice] {
            sqlx::query(INSERT_ORGANIZATION_FOLLOW)
                .bind(user.as_bytes().to_vec())
                .bind("my-org")
                .execute(&pool)
                .await
                .unwrap();
        }

        let anonymous = sqlx::query(SELECT_ORGANIZATION_DETAIL)
            .bind("my-org")
            .bind(Option::<Vec<u8>>::None)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(anonymous.try_get::<i64, _>("follower_count").unwrap(), 2);
        assert_eq!(anonymous.try_get::<i64, _>("following").unwrap(), 0);

        let follower = sqlx::query(SELECT_ORGANIZATION_DETAIL)
            .bind("my-org")
            .bind(alice.as_bytes().to_vec())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(follower.try_get::<i64, _>("follower_count").unwrap(), 2);
        assert_eq!(follower.try_get::<i64, _>("following").unwrap(), 1);

        let outsider = sqlx::query(SELECT_ORGANIZATION_DETAIL)
            .bind("my-org")
            .bind(carol.as_bytes().to_vec())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(outsider.try_get::<i64, _>("following").unwrap(), 0);

        let missing = sqlx::query(SELECT_ORGANIZATION_DETAIL)
            .bind("missing")
            .bind(Option::<Vec<u8>>::None)
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert!(missing.is_none());

        let state = sqlx::query(SELECT_ORGANIZATION_FOLLOW_DETAIL)
            .bind(alice.as_bytes().to_vec())
            .bind("my-org")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(state.try_get::<i64, _>("following").unwrap(), 1);
        assert_eq!(state.try_get::<i64, _>("follower_count").unwrap(), 2);

        let missing_state = sqlx::query(SELECT_ORGANIZATION_FOLLOW_DETAIL)
            .bind(alice.as_bytes().to_vec())
            .bind("missing")
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert!(missing_state.is_none());
    }

    #[tokio::test]
    async fn organization_follows_are_idempotent_and_delete_to_noop() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;
        let alice = Uuid::now_v7();
        test_support::seed_user(&pool, &alice, "alice").await;

        for _ in 0..2 {
            sqlx::query(INSERT_ORGANIZATION_FOLLOW)
                .bind(alice.as_bytes().to_vec())
                .bind("my-org")
                .execute(&pool)
                .await
                .unwrap();
        }
        let follows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM organization_follows")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(follows, 1);

        for _ in 0..2 {
            sqlx::query(DELETE_ORGANIZATION_FOLLOW)
                .bind(alice.as_bytes().to_vec())
                .bind("my-org")
                .execute(&pool)
                .await
                .unwrap();
        }
        let follows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM organization_follows")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(follows, 0);

        // A missing organization inserts and deletes nothing.
        sqlx::query(INSERT_ORGANIZATION_FOLLOW)
            .bind(alice.as_bytes().to_vec())
            .bind("missing")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(DELETE_ORGANIZATION_FOLLOW)
            .bind(alice.as_bytes().to_vec())
            .bind("missing")
            .execute(&pool)
            .await
            .unwrap();
        let follows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM organization_follows")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(follows, 0);
    }

    #[tokio::test]
    async fn lists_organization_followers_in_name_order() {
        let pool = test_support::pool().await;
        let organization_id = Uuid::now_v7();
        test_support::seed_organization(&pool, &organization_id, "my-org").await;
        let topi = Uuid::now_v7();
        let alice = Uuid::now_v7();
        let outsider = Uuid::now_v7();
        test_support::seed_user(&pool, &topi, "topi").await;
        test_support::seed_user(&pool, &alice, "alice").await;
        test_support::seed_user(&pool, &outsider, "outsider").await;
        sqlx::query("UPDATE users SET avatar_url = ? WHERE id = ?")
            .bind("https://example.com/alice.png")
            .bind(alice.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();

        for user in [&topi, &alice] {
            sqlx::query(INSERT_ORGANIZATION_FOLLOW)
                .bind(user.as_bytes().to_vec())
                .bind("my-org")
                .execute(&pool)
                .await
                .unwrap();
        }

        let rows = sqlx::query(SELECT_ORGANIZATION_FOLLOWERS)
            .bind("my-org")
            .fetch_all(&pool)
            .await
            .unwrap();
        let names: Vec<String> = rows
            .iter()
            .map(|row| row.try_get::<String, _>("display_name").unwrap())
            .collect();
        assert_eq!(names, ["alice", "topi"]);
        assert_eq!(
            rows[0].try_get::<Option<String>, _>("avatar_url").unwrap(),
            Some("https://example.com/alice.png".to_owned())
        );

        let empty = sqlx::query(SELECT_ORGANIZATION_FOLLOWERS)
            .bind("other")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(empty.is_empty());
    }
}
