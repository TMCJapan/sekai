//! The route map of the HTTP API (ADR-0041).
//!
//! One module per resource: a handler lives next to its wire types, and
//! new endpoints register here. `admin` owns the admin-only account listing,
//! `auth` serves the static site's account pages, `organizations` owns the
//! namespace and membership, `repos` owns the repository registry, detail,
//! and stars, `history` owns refs and commit-history reads, `sync` owns the
//! sync endpoints (`info/refs`, `fetch`, and `push`), and `users` owns the
//! public profile pages and follows.

mod admin;
mod auth;
mod dimension_sizes;
mod health;
mod history;
mod organizations;
mod repos;
mod sync;
mod users;

#[cfg(test)]
mod commits;
#[cfg(test)]
mod metadata;
#[cfg(test)]
mod refs;
#[cfg(test)]
pub(crate) mod test_support;

use serde::{Serialize, Serializer};
use worker::{Response, Result, Router};

use crate::origin::AllowedOrigin;

/// Reclaim expired account sessions and OAuth flows; the scheduled trigger
/// calls this between auth traffic so rows do not accumulate indefinitely.
pub(crate) use auth::reclaim_expired;

/// The D1 binding declared in `wrangler.toml`: the repository registry
/// (ADR-0044) and the account state behind `/api/auth` share one database.
pub(crate) const DB_BINDING: &str = "DB";

/// Largest number of commits one closure walk may visit, bounding D1 work and
/// worker memory per request. Shared by the sync closure and the public
/// history reachability reads.
pub(crate) const MAX_CLOSURE_COMMITS: usize = 100_000;

/// The methods the API surface serves, kept next to the registrations
/// below. A preflight may only request one of these; the browser matches
/// the actual request against the route map, which reports 404/405 per
/// path, so no per-path preflight table is needed.
pub(crate) const API_METHODS: &[&str] = &["GET", "POST", "DELETE"];

/// Whether a preflight's requested method is one the API serves.
pub(crate) fn serves_method(method: &str) -> bool {
    let method = method.trim();
    API_METHODS
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(method))
}

/// Render Unix millis as the RFC 3339 UTC string the site's `Date` parses.
/// jiff formats in pure Rust, so the wire shape is testable off-worker.
// serde's `serialize_with` contract passes the field by reference.
#[allow(clippy::trivially_copy_pass_by_ref)]
pub(crate) fn serialize_iso<S: Serializer>(millis: &i64, serializer: S) -> Result<S::Ok, S::Error> {
    let timestamp =
        jiff::Timestamp::from_millisecond(*millis).map_err(serde::ser::Error::custom)?;
    serializer.serialize_str(&timestamp.to_string())
}

/// Render a JSON response whose body depends on the viewer's session.
/// Shared caches must not reuse one viewer's response for another account,
/// so the response is private and varies on the headers that select the
/// viewer.
pub(crate) fn viewer_json<T: Serialize>(value: &T) -> Result<Response> {
    let mut response = Response::from_json(value)?;
    let headers = response.headers_mut();
    headers.set("cache-control", "private")?;
    headers.set("vary", "Cookie, Authorization")?;
    Ok(response)
}

/// The whole API surface. Handlers are plain functions, so the map stays
/// readable as the surface grows. The origin the CORS boundary allowed
/// rides along as router data, so state-changing handlers enforce the
/// boundary's decision instead of re-resolving the allow-list.
pub fn router(cors: AllowedOrigin) -> Router<'static, AllowedOrigin> {
    Router::with_data(cors)
        .get("/health", health::get)
        .get_async("/v1/admin/users", admin::list_users)
        .get_async("/v1/organizations", organizations::list)
        .post_async("/v1/organizations", organizations::create)
        .get_async(
            "/v1/organizations/:name/settings/members/search",
            organizations::search_members,
        )
        .get_async(
            "/v1/organizations/:name/settings/members",
            organizations::settings_members,
        )
        .get_async("/v1/organizations/:name/members", organizations::members)
        .post_async("/v1/organizations/:name/members", organizations::add_member)
        .delete_async(
            "/v1/organizations/:name/members/:user_id",
            organizations::remove_member,
        )
        .get_async("/v1/organizations/:name/avatar", organizations::avatar)
        .post_async(
            "/v1/organizations/:name/avatar",
            organizations::update_avatar,
        )
        .delete_async(
            "/v1/organizations/:name/avatar",
            organizations::delete_avatar,
        )
        .get_async(
            "/v1/organizations/:name/followers",
            organizations::followers,
        )
        .post_async("/v1/organizations/:name/follow", organizations::follow)
        .delete_async("/v1/organizations/:name/follow", organizations::unfollow)
        .get_async("/v1/organizations/:name", organizations::detail)
        .get_async("/v1/repos", repos::list)
        .post_async("/v1/repos", repos::create)
        .get_async("/v1/repos/:organization/:name", repos::detail)
        .get_async("/v1/repos/:organization/:name/refs", history::refs)
        .get_async("/v1/repos/:organization/:name/commits", history::commits)
        .get_async("/v1/repos/:organization/:name/info/refs", sync::info_refs)
        .post_async("/v1/repos/:organization/:name/fetch", sync::fetch)
        .post_async("/v1/repos/:organization/:name/push", sync::push)
        .get_async(
            "/v1/repos/:organization/:name/stargazers",
            repos::stargazers,
        )
        .post_async("/v1/repos/:organization/:name/star", repos::star)
        .delete_async("/v1/repos/:organization/:name/star", repos::unstar)
        .get_async(
            "/v1/users/:id/following/organizations",
            users::following_organizations,
        )
        .get_async("/v1/users/:id/following", users::following)
        .get_async("/v1/users/:id/followers", users::followers)
        .post_async("/v1/users/:id/follow", users::follow)
        .delete_async("/v1/users/:id/follow", users::unfollow)
        .get_async("/v1/users/:id", users::detail)
        .get_async("/api/auth/session", auth::session)
        .post_async("/api/auth/logout", auth::logout)
        .get_async("/api/auth/sessions", auth::sessions)
        .delete_async("/api/auth/sessions/:id", auth::revoke_session)
        .post_async("/api/auth/device/start", auth::device_start)
        .post_async("/api/auth/device/approve", auth::device_approve)
        .post_async("/api/auth/device/token", auth::device_token)
        .get_async("/api/auth/:provider/start", auth::start)
        .get_async("/api/auth/:provider/callback", auth::callback)
}
