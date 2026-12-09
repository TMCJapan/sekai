//! Device authorization flow for `sekai auth login` (RFC 8628 shape).
//!
//! The CLI starts a flow and holds the secret `device_code`; the browser
//! approves the short `user_code` while signed in; the CLI polls the token
//! endpoint until the flow is approved, then receives one fresh session,
//! revocable on the account page like any browser session. The flow row is
//! consumed single-use at token issuance, so one code never mints two
//! sessions.

use worker::{Request, Response, Result, RouteContext, Url, console_warn};

use super::cookie::Cookies;
use super::crypto::{random_token, random_user_code, sha256, valid_user_code};
use super::dto::{
    DeviceApproveRequest, DeviceStartRequest, DeviceStartResponse, DeviceTokenRequest,
    DeviceTokenResponse, OkResponse,
};
use super::store::{self, ApproveOutcome, MAX_USER_AGENT_CHARS};
use super::{AuthError, current_session, json, site_url};
use crate::origin::{AllowedOrigin, Origins};
use crate::routes::DB_BINDING;

/// Fresh-code attempts before `device/start` reports `busy`. A user-code
/// collision is astronomically rare, so this only bounds a pathological loop.
const USER_CODE_ATTEMPTS: usize = 5;
/// Device codes are 32 random bytes, base64url-encoded to 43 characters; the
/// cap leaves headroom while bounding unauthenticated input.
const MAX_DEVICE_CODE_CHARS: usize = 128;

/// `POST /api/auth/device/start`: begin a device flow for the CLI.
/// Unauthenticated like the OAuth start; the pending-flow cap and edge rate
/// limiting bound abuse.
pub async fn start(mut request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let Ok(db) = ctx.d1(DB_BINDING) else {
        return AuthError::Unconfigured.respond();
    };
    let body: DeviceStartRequest = match request.json().await {
        Ok(body) => body,
        Err(_) => return AuthError::InvalidRequest.respond(),
    };
    let client = body
        .client
        .map(|client| {
            client
                .chars()
                .take(MAX_USER_AGENT_CHARS)
                .collect::<String>()
        })
        .filter(|client| !client.is_empty());
    let origins = Origins::from_request(&request, &ctx.env)?;

    let now = store::now_millis();
    if let Err(err) = store::cleanup(&db, now).await {
        console_warn!("auth cleanup failed: {err}");
    }
    for _ in 0..USER_CODE_ATTEMPTS {
        let device_code = random_token(32)?;
        let user_code = random_user_code()?;
        let flow = store::NewDeviceFlow {
            device_code_hash: &sha256(&device_code),
            user_code: &user_code,
            client: client.as_deref(),
            created_at: now,
            expires_at: now + store::DEVICE_TTL_MS,
        };
        if store::create_device_flow(&db, &flow).await? {
            let verification_uri = site_url(&origins, "/device");
            let mut complete = Url::parse(&verification_uri)?;
            complete
                .query_pairs_mut()
                .append_pair("user_code", &user_code);
            return json(
                &DeviceStartResponse {
                    device_code,
                    user_code,
                    verification_uri,
                    verification_uri_complete: complete.as_str().to_owned(),
                    expires_in: store::DEVICE_TTL_MS / 1000,
                    interval: store::DEVICE_INTERVAL_SECS,
                },
                200,
            );
        }
    }
    AuthError::Busy.respond()
}

/// `POST /api/auth/device/approve`: the signed-in browser approves the code
/// shown in the terminal. The CORS boundary's origin decision doubles as the
/// CSRF check, as on every state-changing endpoint.
pub async fn approve(mut request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    if ctx.data.is_none() {
        return AuthError::InvalidRequest.respond();
    }
    let db = ctx.d1(DB_BINDING)?;
    let cookies = Cookies::new(&request, &ctx.env)?;
    let Some((_, loaded)) = current_session(&request, &db, &cookies).await? else {
        return AuthError::Unauthorized.respond();
    };
    let body: DeviceApproveRequest = match request.json().await {
        Ok(body) => body,
        Err(_) => return AuthError::InvalidRequest.respond(),
    };
    let user_code = body.user_code.to_ascii_uppercase();
    if !valid_user_code(&user_code) {
        return AuthError::InvalidRequest.respond();
    }
    match store::approve_device_flow(&db, &user_code, &loaded.user.id, store::now_millis()).await? {
        ApproveOutcome::Approved => json(
            &OkResponse {
                ok: true,
                current: None,
            },
            200,
        ),
        ApproveOutcome::NotFound => AuthError::NotFound.respond(),
        ApproveOutcome::Expired => AuthError::ExpiredToken.respond(),
        ApproveOutcome::Conflict => AuthError::AlreadyApproved.respond(),
    }
}

/// `POST /api/auth/device/token`: the CLI polls with its device code. A
/// pending flow reports `authorization_pending`; an approved one is consumed
/// single-use and answers with a fresh session for the approving account.
pub async fn token(mut request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = ctx.d1(DB_BINDING)?;
    let body: DeviceTokenRequest = match request.json().await {
        Ok(body) => body,
        Err(_) => return AuthError::InvalidRequest.respond(),
    };
    if body.device_code.is_empty() || body.device_code.len() > MAX_DEVICE_CODE_CHARS {
        return AuthError::InvalidRequest.respond();
    }
    let device_code_hash = sha256(&body.device_code);
    let now = store::now_millis();
    let Some(flow) = store::load_device_flow(&db, &device_code_hash).await? else {
        return AuthError::NotFound.respond();
    };
    if flow.expires_at <= now {
        store::delete_device_flow(&db, &device_code_hash).await?;
        return AuthError::ExpiredToken.respond();
    }
    if flow.user_id.is_none() {
        return AuthError::AuthorizationPending.respond();
    }
    // The delete is the consumption point: a concurrent poll that already
    // redeemed the flow leaves nothing here, and this one reports not_found.
    let Some(approved) = store::consume_device_flow(&db, &device_code_hash).await? else {
        return AuthError::NotFound.respond();
    };
    let session = store::create_session(&db, approved.user_id, approved.client.as_deref()).await?;
    // The flow's user reference cascades on user deletion, so an approved
    // flow always names a live account.
    let user = store::load_user(&db, &approved.user_id)
        .await?
        .ok_or_else(|| worker::Error::RustError("approved device flow lost its user".to_owned()))?;
    json(
        &DeviceTokenResponse {
            token: session.token,
            expires_at: session.expires_at,
            user,
        },
        200,
    )
}
