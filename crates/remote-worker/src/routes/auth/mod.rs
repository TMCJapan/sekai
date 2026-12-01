//! `/api/auth`: account sessions backed by D1.
//!
//! The static site only receives opaque cookies. Account state lives in D1
//! and is provider-neutral: `users` own `identities` and `sessions`, so
//! several devices can share one account.

mod cookies;
mod dto;
mod store;

use serde::Serialize;
use uuid::Uuid;
use worker::{D1Database, Env, Request, Response, Result, RouteContext, console_warn};

use cookies::SameSite;
use dto::{ErrorBody, OkResponse, SessionResponse, SessionSummary, SessionsResponse};
use store::LoadedSession;

use crate::origin::AllowedOrigin;
use crate::routes::DB_BINDING;

const SESSION_COOKIE: &str = "sekai_session";

/// The auth error envelope: `{"error": code}` with its HTTP status.
#[derive(Debug, Clone, Copy)]
enum AuthError {
    InvalidRequest,
    Unauthorized,
    NotFound,
}

impl AuthError {
    fn respond(self) -> Result<Response> {
        let (status, code) = match self {
            Self::InvalidRequest => (400, "invalid_request"),
            Self::Unauthorized => (401, "unauthorized"),
            Self::NotFound => (404, "not_found"),
        };
        json(&ErrorBody { error: code }, status)
    }
}

fn json<T: Serialize>(value: &T, status: u16) -> Result<Response> {
    let mut response = Response::from_json(value)?.with_status(status);
    let headers = response.headers_mut();
    headers.set("cache-control", "no-store")?;
    headers.set("x-content-type-options", "nosniff")?;
    Ok(response)
}

fn with_cookie(mut response: Response, cookie: &str) -> Result<Response> {
    response.headers_mut().append("set-cookie", cookie)?;
    Ok(response)
}

/// Parse `AUTH_COOKIE_SAMESITE`. `None` requires HTTPS; an unusable value
/// reports `None` so the caller can fall back to Lax with a warning.
fn parse_same_site(value: &str, secure: bool) -> Option<SameSite> {
    match value.trim().to_ascii_lowercase().as_str() {
        "" | "lax" => Some(SameSite::Lax),
        "strict" => Some(SameSite::Strict),
        "none" if secure => Some(SameSite::None),
        _ => None,
    }
}

fn same_site(env: &Env, secure: bool) -> SameSite {
    let Ok(configured) = env.var("AUTH_COOKIE_SAMESITE") else {
        return SameSite::Lax;
    };
    let configured = configured.to_string();
    parse_same_site(&configured, secure).unwrap_or_else(|| {
        console_warn!("AUTH_COOKIE_SAMESITE={configured:?} is not usable here; using Lax");
        SameSite::Lax
    })
}

fn cookie_name(request: &Request) -> Result<String> {
    Ok(cookies::prefixed_name(
        cookies::is_secure(request)?,
        SESSION_COOKIE,
    ))
}

fn session_cookie(request: &Request, env: &Env, token: &str, max_age: i64) -> Result<String> {
    let secure = cookies::is_secure(request)?;
    Ok(cookies::serialize(
        &cookies::prefixed_name(secure, SESSION_COOKIE),
        token,
        max_age,
        secure,
        same_site(env, secure),
    ))
}

fn clear_cookie(request: &Request, env: &Env) -> Result<String> {
    session_cookie(request, env, "", 0)
}

/// The live session behind the request's cookie, with the raw token for
/// the sliding cookie refresh.
async fn current_session(
    request: &Request,
    db: &D1Database,
) -> Result<Option<(String, LoadedSession)>> {
    let Some(token) = cookies::read(request, &cookie_name(request)?)? else {
        return Ok(None);
    };
    Ok(store::load(db, &token, store::now_millis())
        .await?
        .map(|loaded| (token, loaded)))
}

/// `GET /api/auth/session`: the signed-in account, or an anonymous body.
/// Refreshes the cookie so its lifetime slides with the stored session.
pub async fn session(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = ctx.d1(DB_BINDING)?;
    let Some((token, loaded)) = current_session(&request, &db).await? else {
        return json(
            &SessionResponse {
                user: None,
                identities: Vec::new(),
            },
            200,
        );
    };

    let mut identities = store::list_identities(&db, &loaded.user.id).await?;
    for identity in &mut identities {
        identity.provider_label = dto::provider_label(&identity.provider).to_owned();
    }
    let remaining = ((loaded.session.expires_at - store::now_millis()) / 1000).max(1);
    let cookie = session_cookie(&request, &ctx.env, &token, remaining)?;
    with_cookie(
        json(
            &SessionResponse {
                user: Some(loaded.user),
                identities,
            },
            200,
        )?,
        &cookie,
    )
}

/// `POST /api/auth/logout`: revoke the cookie's session and clear it.
pub async fn logout(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    if ctx.data.is_none() {
        return AuthError::InvalidRequest.respond();
    }
    let db = ctx.d1(DB_BINDING)?;
    if let Some(token) = cookies::read(&request, &cookie_name(&request)?)? {
        store::delete_by_token(&db, &token).await?;
    }
    with_cookie(
        json(
            &OkResponse {
                ok: true,
                current: None,
            },
            200,
        )?,
        &clear_cookie(&request, &ctx.env)?,
    )
}

/// `GET /api/auth/sessions`: every live session of the signed-in account.
pub async fn sessions(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = ctx.d1(DB_BINDING)?;
    let Some((_, loaded)) = current_session(&request, &db).await? else {
        return AuthError::Unauthorized.respond();
    };
    let rows = store::list_sessions(&db, &loaded.user.id, store::now_millis()).await?;
    let sessions = rows
        .iter()
        .map(|row| SessionSummary::new(row, &loaded.session.id))
        .collect();
    json(&SessionsResponse { sessions }, 200)
}

/// `DELETE /api/auth/sessions/:id`: revoke one of the account's sessions.
pub async fn revoke_session(
    request: Request,
    ctx: RouteContext<AllowedOrigin>,
) -> Result<Response> {
    if ctx.data.is_none() {
        return AuthError::InvalidRequest.respond();
    }
    let db = ctx.d1(DB_BINDING)?;
    let Some((_, loaded)) = current_session(&request, &db).await? else {
        return AuthError::Unauthorized.respond();
    };
    let Some(session_id) = ctx.param("id").and_then(|id| Uuid::parse_str(id).ok()) else {
        return AuthError::InvalidRequest.respond();
    };
    if !store::revoke(&db, &loaded.user.id, &session_id).await? {
        return AuthError::NotFound.respond();
    }
    let current = session_id == loaded.session.id;
    let response = json(
        &OkResponse {
            ok: true,
            current: Some(current),
        },
        200,
    )?;
    if current {
        return with_cookie(response, &clear_cookie(&request, &ctx.env)?);
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_trimmed_case_insensitive_same_site_policy() {
        assert_eq!(parse_same_site("", true), Some(SameSite::Lax));
        assert_eq!(parse_same_site(" Lax\n", true), Some(SameSite::Lax));
        assert_eq!(parse_same_site("STRICT ", true), Some(SameSite::Strict));
        assert_eq!(parse_same_site(" none\t", true), Some(SameSite::None));
    }

    #[test]
    fn rejects_unusable_same_site_values() {
        // Browsers reject SameSite=None without Secure.
        assert_eq!(parse_same_site("none", false), None);
        assert_eq!(parse_same_site("laxx", true), None);
    }
}
