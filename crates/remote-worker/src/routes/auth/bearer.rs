//! Bearer authentication for non-browser clients.
//!
//! A session token is the credential; the transport (cookie or
//! `Authorization: Bearer`) does not change what it authenticates.

use serde::Serialize;
use worker::{Request, Response, Result, RouteContext, console_error, console_log};

use crate::error::ApiError;
use crate::origin::AllowedOrigin;
use crate::routes::DB_BINDING;

use super::{json, store};

/// `GET /v1/auth/me`: the account a bearer token belongs to, `snake_case`
/// like every other `/v1` payload (ADR-0041).
#[derive(Serialize)]
struct AuthMe {
    id: String,
    display_name: String,
    avatar_url: Option<String>,
}

/// `GET /v1/auth/me`: resolve a bearer token to its account.
///
/// This is both the CLI's `auth login` verification step and the
/// authentication entry point future `/v1` resources reuse.
pub async fn me(req: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err),
    };
    let authorization = req.headers().get("authorization")?;
    let Some(token) = bearer_token(authorization.as_deref()) else {
        return unauthorized();
    };
    let loaded = match store::load(&db, token, store::now_millis()).await {
        Ok(loaded) => loaded,
        Err(err) => return storage_error(err),
    };
    let Some(loaded) = loaded else {
        return unauthorized();
    };
    console_log!("GET /v1/auth/me: user={}", loaded.user.id);
    json(
        &AuthMe {
            id: loaded.user.id.to_string(),
            display_name: loaded.user.display_name,
            avatar_url: loaded.user.avatar_url,
        },
        200,
    )
}

/// Parse `Authorization: Bearer <token>`. The scheme is case-insensitive
/// and the token must be the only other whitespace-separated field.
fn bearer_token(header: Option<&str>) -> Option<&str> {
    let mut parts = header?.split_ascii_whitespace();
    let scheme = parts.next()?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = parts.next()?;
    parts.next().is_none().then_some(token)
}

fn unauthorized() -> Result<Response> {
    let mut response = ApiError {
        code: "unauthorized",
        message: "missing or invalid bearer token".to_owned(),
    }
    .respond(401)?;
    response.headers_mut().set("www-authenticate", "Bearer")?;
    Ok(response)
}

fn storage_error(err: impl std::fmt::Display) -> Result<Response> {
    console_error!("session storage failed: {err}");
    ApiError {
        code: "storage_error",
        message: "session storage failed".to_owned(),
    }
    .respond(500)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bearer_headers() {
        assert_eq!(bearer_token(Some("Bearer abc")), Some("abc"));
        assert_eq!(bearer_token(Some("bearer abc")), Some("abc"));
        assert_eq!(bearer_token(Some("  Bearer   abc  ")), Some("abc"));
        for bad in [
            None,
            Some(""),
            Some("Bearer"),
            Some("Basic abc"),
            Some("Bearer a b"),
        ] {
            assert_eq!(bearer_token(bad), None, "{bad:?}");
        }
    }
}
