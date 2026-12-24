//! Cloudflare Workers host for the sekai remote sync HTTP API (ADR-0041).
//!
//! This is the edge deployment of the API, separate from `sekai serve`:
//! it compiles to `wasm32-unknown-unknown` on the Workers runtime, so there
//! is no tokio and no filesystem - repository records live in the D1
//! registry bound as `DB` (ADR-0044). `GET /health`, `/v1/organizations`,
//! its public detail, avatar and member listings, `GET /v1/repos`, repository
//! create/detail, one-star-per-user toggles, public user profiles, the
//! admin-only account listing, and the read side of the sync protocol
//! (`info/refs` and `fetch`) exist so far;
//! organizations group users and own the repository namespace, so creation
//! and listing share the registry, keyed by immutable UUID v7 ids so rename
//! and transfer can move the address (ADR-0042, ADR-0043, ADR-0045,
//! ADR-0046). Public profiles also expose follow counts, a follow toggle,
//! and following / follower listings (ADR-0054), and accounts can follow
//! organizations with follower and followed-organization listings
//! (ADR-0057). The push side of the sync surface grows as ADR-0041 lands.
//!
//! `/api/auth` backs the static site's account pages. Account state lives in
//! the same D1 database through the `DB` binding; the site itself ships no
//! server code.
//!
//! Layout: this file is the fetch entry point and the CORS boundary;
//! `origin` holds the allow-list behind it. `routes` holds the route map
//! and one module per resource (handler next to its wire types); `error`
//! holds the API-wide error body every handler shares.

mod error;
mod origin;
mod routes;

use worker::{
    Context, Env, Method, Request, Response, Result, ScheduleContext, ScheduledEvent,
    console_error, console_warn, event,
};

use origin::Origins;

/// The request headers a preflight may ask for; the site sends JSON bodies
/// and an `Accept` header, nothing else.
const PREFLIGHT_HEADERS: &[&str] = &["content-type", "accept"];

/// Add the CORS headers a normal response needs. The method and header
/// lists are only meaningful on a preflight and are added by [`preflight`].
fn with_cors(mut response: Response, allowed: Option<&str>) -> Result<Response> {
    let headers = response.headers_mut();
    // Shared caches must not serve a response without CORS headers to an
    // allowed origin, so every response varies on Origin, not just the
    // credentialed ones.
    origin::vary_origin(headers)?;
    if let Some(origin) = allowed {
        headers.set("access-control-allow-origin", origin)?;
        headers.set("access-control-allow-credentials", "true")?;
    }
    Ok(response)
}

fn allows_preflight_headers(requested: Option<&str>) -> bool {
    requested.is_none_or(|requested| {
        requested.split(',').all(|name| {
            let name = name.trim();
            name.is_empty()
                || PREFLIGHT_HEADERS
                    .iter()
                    .any(|allowed| name.eq_ignore_ascii_case(allowed))
        })
    })
}

/// Whether a preflight passes the policy: an allowed origin, a method the
/// API serves, and only allow-listed headers. Path-level enforcement stays
/// with the router, which answers the actual request with 404/405.
fn grants_preflight(allowed: Option<&str>, method: &str, headers: Option<&str>) -> bool {
    allowed.is_some() && routes::serves_method(method) && allows_preflight_headers(headers)
}

/// Answer a CORS preflight that passed [`grants_preflight`]; anything else
/// is refused without CORS headers.
fn preflight(
    allowed: Option<&str>,
    method: &str,
    requested_headers: Option<&str>,
) -> Result<Response> {
    if !grants_preflight(allowed, method, requested_headers) {
        return with_cors(Response::empty()?.with_status(403), None);
    }
    let mut response = with_cors(Response::empty()?.with_status(204), allowed)?;
    let headers = response.headers_mut();
    headers.set(
        "access-control-allow-methods",
        &routes::API_METHODS.join(", "),
    )?;
    headers.set(
        "access-control-allow-headers",
        &PREFLIGHT_HEADERS.join(", "),
    )?;
    Ok(response)
}

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    let origin = req.headers().get("origin")?;
    let origins = Origins::from_request(&req, &env)?;
    let allowed = origin.as_deref().filter(|origin| origins.allows(origin));

    // A preflight carries both Origin and Access-Control-Request-Method;
    // a bare OPTIONS falls through to the router like any other request.
    if req.method() == Method::Options && origin.is_some() {
        let requested_method = req.headers().get("access-control-request-method")?;
        if let Some(method) = requested_method {
            let requested_headers = req.headers().get("access-control-request-headers")?;
            return preflight(allowed, &method, requested_headers.as_deref());
        }
    }

    let response = routes::router(allowed.map(str::to_owned))
        .run(req, env)
        .await?;
    with_cors(response, allowed)
}

/// Daily cron (`wrangler.toml` `[triggers]`): reclaim expired account sessions
/// and OAuth flows even when no auth traffic ran the opportunistic cleanup.
#[event(scheduled)]
async fn scheduled(_event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    let Ok(db) = env.d1(routes::DB_BINDING) else {
        console_error!("scheduled cleanup: missing {} binding", routes::DB_BINDING);
        return;
    };
    if let Err(err) = routes::reclaim_expired(&db).await {
        console_warn!("scheduled cleanup failed: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITE: Option<&str> = Some("https://site.example");

    #[test]
    fn accepts_only_known_preflight_headers() {
        assert!(allows_preflight_headers(None));
        assert!(allows_preflight_headers(Some("")));
        assert!(allows_preflight_headers(Some("content-type")));
        assert!(allows_preflight_headers(Some(" Content-Type , Accept ")));
        assert!(!allows_preflight_headers(Some("x-requested-with")));
        assert!(!allows_preflight_headers(Some("content-type, x-custom")));
    }

    #[test]
    fn grants_only_allowed_origins_methods_and_headers() {
        assert!(grants_preflight(SITE, "GET", None));
        assert!(grants_preflight(
            SITE,
            "post",
            Some(" Content-Type , Accept ")
        ));
        assert!(grants_preflight(SITE, "DELETE", None));
        assert!(!grants_preflight(None, "GET", None));
        assert!(!grants_preflight(SITE, "PUT", None));
        assert!(!grants_preflight(
            SITE,
            "GET",
            Some("content-type, x-custom")
        ));
    }
}
