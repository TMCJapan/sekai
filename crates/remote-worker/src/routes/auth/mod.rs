//! `/api/auth`: Discord and GitHub sign-in, account sessions, identity
//! linking, and the device flow behind `sekai auth login`.
//!
//! The static site only receives opaque cookies. Account state lives in D1
//! and is provider-neutral: `users` own `identities` and `sessions`, so
//! several devices and several sign-in methods can share one account. The
//! OAuth flow is server-side and single-use (see `store`); the browser holds
//! only the `state` that names its flow. The device flow (`device`) is its
//! terminal-facing sibling: the CLI holds the secret device code, and the
//! browser approves the short user code while signed in.

mod cookie;
mod crypto;
mod device;
mod dto;
mod provider;
mod store;

use serde::Serialize;
use uuid::Uuid;
use worker::{
    D1Database, Env, Request, Response, Result, RouteContext, Url, console_error, console_warn,
};

use cookie::Cookies;
use crypto::{pkce_challenge, random_token, sha256};
use dto::{ErrorBody, OkResponse, SessionResponse, SessionSummary, SessionsResponse};
use provider::Provider;
use store::{LinkResult, LoadedSession};

pub(crate) use store::has_role;

use crate::origin::{AllowedOrigin, Origins};
use crate::routes::DB_BINDING;

pub use device::{approve as device_approve, start as device_start, token as device_token};
pub(crate) use store::now_millis;

/// The auth error envelope: `{"error": code}` with its HTTP status. The OAuth
/// callbacks report the same codes as `?error=` on the site redirect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthError {
    Unconfigured,
    Denied,
    State,
    Provider,
    IdentityConflict,
    LinkRequiresLogin,
    InvalidRequest,
    Unauthorized,
    NotFound,
    Busy,
    AuthorizationPending,
    ExpiredToken,
    AlreadyApproved,
}

impl AuthError {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Unconfigured => "unconfigured",
            Self::Denied => "denied",
            Self::State => "state",
            Self::Provider => "provider",
            Self::IdentityConflict => "identity_conflict",
            Self::LinkRequiresLogin => "link_requires_login",
            Self::InvalidRequest => "invalid_request",
            Self::Unauthorized => "unauthorized",
            Self::NotFound => "not_found",
            Self::Busy => "busy",
            Self::AuthorizationPending => "authorization_pending",
            Self::ExpiredToken => "expired_token",
            Self::AlreadyApproved => "already_approved",
        }
    }

    const fn status(self) -> u16 {
        match self {
            Self::Unauthorized => 401,
            Self::LinkRequiresLogin => 403,
            Self::NotFound => 404,
            Self::IdentityConflict | Self::AlreadyApproved => 409,
            Self::Busy => 503,
            Self::InvalidRequest
            | Self::Unconfigured
            | Self::Denied
            | Self::State
            | Self::Provider
            | Self::AuthorizationPending
            | Self::ExpiredToken => 400,
        }
    }

    fn respond(self) -> Result<Response> {
        json(
            &ErrorBody {
                error: self.as_str(),
            },
            self.status(),
        )
    }
}

fn json<T: Serialize>(value: &T, status: u16) -> Result<Response> {
    let mut response = Response::from_json(value)?.with_status(status);
    let headers = response.headers_mut();
    headers.set("cache-control", "no-store")?;
    headers.set("x-content-type-options", "nosniff")?;
    Ok(response)
}

fn with_cookies(mut response: Response, cookies: &[String]) -> Result<Response> {
    let headers = response.headers_mut();
    for cookie in cookies {
        headers.append("set-cookie", cookie)?;
    }
    Ok(response)
}

fn redirect(location: &str, cookies: &[String]) -> Result<Response> {
    // `Response::redirect` wraps a runtime-created response whose headers are
    // immutable, so build the 302 explicitly to attach cookies and Location.
    let mut response = Response::empty()?.with_status(302);
    let headers = response.headers_mut();
    headers.set("location", location)?;
    headers.set("cache-control", "no-store")?;
    with_cookies(response, cookies)
}

fn site_url(origins: &Origins, path: &str) -> String {
    format!("{}{path}", origins.site())
}

/// Longest accepted `next` path, in bytes: enough for `/device?user_code=...`
/// and any future site page, far below any URL limit.
const MAX_NEXT_PATH_BYTES: usize = 512;

/// Validate the OAuth `next` parameter: a site-relative path the callback
/// may redirect to after login (the device page survives the provider round
/// trip through it). Only a single leading slash is allowed - `//` and `/\`
/// would smuggle an authority into the redirect - and control characters are
/// refused. Anything unusable falls back to the default `/account`.
fn sanitize_next(raw: Option<String>) -> Option<String> {
    let path = raw?;
    let usable = path.starts_with('/')
        && !path.starts_with("//")
        && !path.starts_with("/\\")
        && path.len() <= MAX_NEXT_PATH_BYTES
        && !path.chars().any(char::is_control);
    usable.then_some(path)
}

fn login_redirect(origins: &Origins, code: AuthError, cookies: &[String]) -> Result<Response> {
    redirect(
        &site_url(origins, &format!("/login?error={}", code.as_str())),
        cookies,
    )
}

fn account_redirect(
    origins: &Origins,
    linked: Option<&str>,
    error: Option<AuthError>,
    cookies: &[String],
) -> Result<Response> {
    let mut url = Url::parse(&site_url(origins, "/account"))?;
    if let Some(provider) = linked {
        url.query_pairs_mut().append_pair("linked", provider);
    }
    if let Some(code) = error {
        url.query_pairs_mut().append_pair("error", code.as_str());
    }
    redirect(url.as_str(), cookies)
}

/// The live session behind the request's cookie, with the raw token for
/// the sliding cookie refresh.
async fn current_session(
    request: &Request,
    db: &D1Database,
    cookies: &Cookies,
) -> Result<Option<(String, LoadedSession)>> {
    let Some(token) = cookies.read_session(request)? else {
        return Ok(None);
    };
    Ok(store::load(db, &token, store::now_millis())
        .await?
        .map(|loaded| (token, loaded)))
}

/// Resolve the signed-in user behind the request's credential, if any.
/// Resource handlers outside `auth` use this to authenticate and authorize.
///
/// The CLI sends the session it received from the device flow as
/// `Authorization: Bearer <token>`; the browser keeps using its cookie. A
/// bearer header takes precedence, so an explicit token is never silently
/// replaced by an unrelated cookie.
pub(crate) async fn current_user_id(
    request: &Request,
    env: &Env,
    db: &D1Database,
) -> Result<Option<Uuid>> {
    if let Some(header) = request.headers().get("authorization")? {
        let Some(token) = bearer_token(&header) else {
            return Ok(None);
        };
        return Ok(store::load(db, token, store::now_millis())
            .await?
            .map(|loaded| loaded.user.id));
    }
    let cookies = Cookies::new(request, env)?;
    Ok(current_session(request, db, &cookies)
        .await?
        .map(|(_, loaded)| loaded.user.id))
}

/// The token in an `Authorization: Bearer <token>` header. Other schemes and
/// malformed values authenticate nothing.
fn bearer_token(header: &str) -> Option<&str> {
    let mut parts = header.split_whitespace();
    match (parts.next(), parts.next(), parts.next()) {
        (Some(scheme), Some(token), None) if scheme.eq_ignore_ascii_case("bearer") => Some(token),
        _ => None,
    }
}

/// Reclaim expired sessions and flows; the scheduled trigger calls this so
/// rows are reclaimed even when no auth traffic runs the opportunistic cleanup.
pub(crate) async fn reclaim_expired(db: &D1Database) -> Result<()> {
    store::cleanup(db, store::now_millis()).await
}

/// `GET /api/auth/session`: the signed-in account, or an anonymous body.
/// Refreshes the cookie so its lifetime slides with the stored session.
pub async fn session(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = ctx.d1(DB_BINDING)?;
    let cookies = Cookies::new(&request, &ctx.env)?;
    let Some((token, loaded)) = current_session(&request, &db, &cookies).await? else {
        return json(
            &SessionResponse {
                user: None,
                identities: Vec::new(),
                roles: Vec::new(),
            },
            200,
        );
    };

    let mut identities = store::list_identities(&db, &loaded.user.id).await?;
    for identity in &mut identities {
        identity.provider_label = dto::provider_label(&identity.provider).to_owned();
    }
    let roles = store::list_roles(&db, &loaded.user.id).await?;
    let remaining = ((loaded.session.expires_at - store::now_millis()) / 1000).max(1);
    with_cookies(
        json(
            &SessionResponse {
                user: Some(loaded.user),
                identities,
                roles,
            },
            200,
        )?,
        &[cookies.session(&token, remaining)],
    )
}

/// `POST /api/auth/logout`: revoke the cookie's session and clear it.
pub async fn logout(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    if ctx.data.is_none() {
        return AuthError::InvalidRequest.respond();
    }
    let db = ctx.d1(DB_BINDING)?;
    let cookies = Cookies::new(&request, &ctx.env)?;
    if let Some(token) = cookies.read_session(&request)? {
        store::delete_by_token(&db, &token).await?;
    }
    with_cookies(
        json(
            &OkResponse {
                ok: true,
                current: None,
            },
            200,
        )?,
        &[cookies.clear_session()],
    )
}

/// `GET /api/auth/sessions`: every live session of the signed-in account.
pub async fn sessions(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = ctx.d1(DB_BINDING)?;
    let cookies = Cookies::new(&request, &ctx.env)?;
    let Some((_, loaded)) = current_session(&request, &db, &cookies).await? else {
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
    let cookies = Cookies::new(&request, &ctx.env)?;
    let Some((_, loaded)) = current_session(&request, &db, &cookies).await? else {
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
        return with_cookies(response, &[cookies.clear_session()]);
    }
    Ok(response)
}

/// `GET /api/auth/:provider/start`: begin an OAuth flow. `?mode=link` attaches
/// the provider to the signed-in account instead of signing in. The flow row
/// (state hash, PKCE verifier, mode, link target, expiry) lives in D1; the
/// browser only receives the opaque `state` that names it.
pub async fn start(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let Some(provider) = ctx.param("provider").and_then(|id| Provider::parse(id)) else {
        return AuthError::InvalidRequest.respond();
    };
    let cookies = Cookies::new(&request, &ctx.env)?;
    let origins = Origins::from_request(&request, &ctx.env)?;
    let clear_flow = cookies.clear_flow();
    let Ok(db) = ctx.d1(DB_BINDING) else {
        return login_redirect(&origins, AuthError::Unconfigured, &[clear_flow]);
    };
    if !provider.is_configured(&ctx.env) {
        return login_redirect(&origins, AuthError::Unconfigured, &[clear_flow]);
    }

    let now = store::now_millis();
    let link_mode = request
        .url()?
        .query_pairs()
        .any(|(key, value)| key == "mode" && value == "link");
    let mode = if link_mode { "link" } else { "login" };
    // A login flow may carry the site page to return to (the device approval
    // page rides this through the provider round trip); a link flow always
    // lands on the account page.
    let next_path = if link_mode {
        None
    } else {
        sanitize_next(
            request
                .url()?
                .query_pairs()
                .find(|(key, _)| key == "next")
                .map(|(_, value)| value.into_owned()),
        )
    };

    // A link flow must survive the provider's cross-site callback, where a
    // `Strict` session cookie would be withheld; relax it to `Lax` for the
    // round trip and restore the configured policy at the callback.
    let (link_user_id, relaxed_session) = if link_mode {
        let Some((token, loaded)) = current_session(&request, &db, &cookies).await? else {
            return login_redirect(&origins, AuthError::LinkRequiresLogin, &[clear_flow]);
        };
        let remaining = ((loaded.session.expires_at - now) / 1000).max(1);
        (
            Some(loaded.user.id),
            Some(cookies.session_lax(&token, remaining)),
        )
    } else {
        (None, None)
    };

    let state = random_token(32)?;
    let verifier = random_token(32)?;
    let redirect_uri = format!("{}/api/auth/{}/callback", origins.app(), provider.id());
    // Build the authorize URL before persisting the flow, so a configuration
    // error cannot leave an orphan row behind.
    let authorize_url =
        provider.authorize_url(&ctx.env, &redirect_uri, &state, &pkce_challenge(&verifier))?;

    if let Err(err) = store::cleanup(&db, now).await {
        console_warn!("auth cleanup failed: {err}");
    }
    let flow = store::NewFlow {
        state_hash: &sha256(&state),
        provider: provider.id(),
        code_verifier: &verifier,
        redirect_uri: &redirect_uri,
        mode,
        link_user_id,
        next_path: next_path.as_deref(),
        created_at: now,
        expires_at: now + store::FLOW_TTL_MS,
    };
    if !store::create_flow(&db, &flow).await? {
        return login_redirect(&origins, AuthError::Busy, &[clear_flow]);
    }

    let mut set_cookies = vec![cookies.flow(&state, store::FLOW_TTL_MS / 1000)];
    if let Some(relaxed) = relaxed_session {
        set_cookies.push(relaxed);
    }
    redirect(authorize_url.as_str(), &set_cookies)
}

/// `GET /api/auth/:provider/callback`: finish an OAuth flow, then sign in or
/// link the identity.
pub async fn callback(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let Some(provider) = ctx.param("provider").and_then(|id| Provider::parse(id)) else {
        return AuthError::InvalidRequest.respond();
    };
    let cookies = Cookies::new(&request, &ctx.env)?;
    let origins = Origins::from_request(&request, &ctx.env)?;
    let clear_flow = cookies.clear_flow();
    let Ok(db) = ctx.d1(DB_BINDING) else {
        return login_redirect(&origins, AuthError::Unconfigured, &[clear_flow]);
    };
    if !provider.is_configured(&ctx.env) {
        return login_redirect(&origins, AuthError::Unconfigured, &[clear_flow]);
    }

    let url = request.url()?;
    let query = |key: &str| {
        url.query_pairs()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
    };
    let cookie_state = cookies.read_flow(&request)?;

    if let Some(provider_error) = query("error") {
        // The user denied (or the provider failed): invalidate the started flow.
        if let Some(state) = &cookie_state
            && let Err(err) = store::delete_flow(&db, &sha256(state)).await
        {
            console_warn!("failed to invalidate OAuth flow: {err}");
        }
        let code = if provider_error == "access_denied" {
            AuthError::Denied
        } else {
            AuthError::Provider
        };
        return login_redirect(&origins, code, &[clear_flow]);
    }

    let Some(code) = query("code") else {
        return login_redirect(&origins, AuthError::State, &[clear_flow]);
    };
    let Some(state) = query("state") else {
        return login_redirect(&origins, AuthError::State, &[clear_flow]);
    };
    let Some(cookie_state) = cookie_state else {
        return login_redirect(&origins, AuthError::State, &[clear_flow]);
    };
    if state != cookie_state {
        return login_redirect(&origins, AuthError::State, &[clear_flow]);
    }

    let now = store::now_millis();
    let Some(flow) = store::consume_flow(&db, &sha256(&state), provider.id(), now).await? else {
        return login_redirect(&origins, AuthError::State, &[clear_flow]);
    };

    let profile = match provider
        .fetch_profile(&ctx.env, &code, &flow.redirect_uri, &flow.code_verifier)
        .await
    {
        Ok(profile) => profile,
        Err(err) => {
            console_error!("oauth callback failed for {}: {err}", provider.id());
            return login_redirect(&origins, AuthError::Provider, &[clear_flow]);
        }
    };

    if let Err(err) = store::cleanup(&db, now).await {
        console_warn!("auth cleanup failed: {err}");
    }

    if flow.mode == "link" {
        // The link target is server-side, but the account must still be signed
        // in as that user when the flow completes.
        let Some((token, loaded)) = current_session(&request, &db, &cookies).await? else {
            return login_redirect(&origins, AuthError::LinkRequiresLogin, &[clear_flow]);
        };
        if flow.link_user_id != Some(loaded.user.id) {
            return login_redirect(&origins, AuthError::LinkRequiresLogin, &[clear_flow]);
        }
        // Restore the configured session policy after the relaxed link cookie.
        let remaining = ((loaded.session.expires_at - now) / 1000).max(1);
        let restore = cookies.session(&token, remaining);
        return match store::link_identity(&db, &loaded.user.id, provider.id(), &profile).await? {
            LinkResult::Conflict => account_redirect(
                &origins,
                None,
                Some(AuthError::IdentityConflict),
                &[clear_flow, restore],
            ),
            LinkResult::Linked => {
                account_redirect(&origins, Some(provider.id()), None, &[clear_flow, restore])
            }
        };
    }

    let user_id = store::sign_in(&db, provider.id(), &profile).await?;
    let session = store::create_session(
        &db,
        user_id,
        request.headers().get("user-agent")?.as_deref(),
    )
    .await?;
    let max_age = (session.expires_at - now) / 1000;
    let target = flow.next_path.as_deref().unwrap_or("/account");
    redirect(
        &site_url(&origins, target),
        &[clear_flow, cookies.session(&session.token, max_age)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_bearer_authorization_tokens() {
        assert_eq!(bearer_token("Bearer session-token"), Some("session-token"));
        assert_eq!(
            bearer_token("bearer   session-token "),
            Some("session-token")
        );
        assert_eq!(bearer_token("Bearer opaque=token"), Some("opaque=token"));
        assert_eq!(bearer_token("Basic session-token"), None);
        assert_eq!(bearer_token("Bearer"), None);
        assert_eq!(bearer_token("Bearer one two"), None);
        assert_eq!(bearer_token(""), None);
    }

    #[test]
    fn maps_expected_error_statuses() {
        assert_eq!(AuthError::Unauthorized.status(), 401);
        assert_eq!(AuthError::LinkRequiresLogin.status(), 403);
        assert_eq!(AuthError::NotFound.status(), 404);
        assert_eq!(AuthError::InvalidRequest.status(), 400);
        assert_eq!(AuthError::IdentityConflict.status(), 409);
        assert_eq!(AuthError::Busy.status(), 503);
        assert_eq!(AuthError::AuthorizationPending.status(), 400);
        assert_eq!(AuthError::ExpiredToken.status(), 400);
        assert_eq!(AuthError::AlreadyApproved.status(), 409);
    }

    #[test]
    fn keeps_next_paths_on_the_site() {
        assert_eq!(
            sanitize_next(Some("/device?user_code=BCDF-GHJK".to_owned())).as_deref(),
            Some("/device?user_code=BCDF-GHJK")
        );
        assert_eq!(
            sanitize_next(Some("/account".to_owned())).as_deref(),
            Some("/account")
        );
        assert_eq!(sanitize_next(None), None);
        // Open-redirect shapes fall back to the default target.
        assert_eq!(sanitize_next(Some("//evil.example".to_owned())), None);
        assert_eq!(sanitize_next(Some("/\\evil.example".to_owned())), None);
        assert_eq!(sanitize_next(Some("https://evil.example".to_owned())), None);
        assert_eq!(sanitize_next(Some("device".to_owned())), None);
        assert_eq!(sanitize_next(Some("/a\0b".to_owned())), None);
        assert_eq!(sanitize_next(Some("/a\nb".to_owned())), None);
        assert_eq!(
            sanitize_next(Some(format!("/{}", "a".repeat(MAX_NEXT_PATH_BYTES)))),
            None
        );
    }
}
