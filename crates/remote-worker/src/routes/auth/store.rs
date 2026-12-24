//! D1 persistence for accounts, identities, sessions, OAuth flows, and
//! device flows.
//!
//! Account, identity, and session ids are time-ordered UUID v7 values stored
//! as 16-byte BLOBs, matching the repository registry. Tokens never reach a
//! table in plaintext: sessions store the SHA-256 hash of the cookie token,
//! OAuth flows store the hash of the `state`, and device flows store the hash
//! of the CLI's device code. The OAuth flow row also keeps the PKCE verifier,
//! redirect URI, mode, link target, and expiry server-side, so the browser
//! cannot forge or extend a flow; it is consumed single-use. A device flow
//! binds to the account that approves its user code and is consumed
//! single-use at token issuance.
//!
//! Every statement is built as a backend-neutral [`Statement`] (SQL plus bound
//! [`Param`]s). Production binds them through the D1 JS bridge; the native tests
//! run the very same statements against SQLite (D1's engine), so the
//! batch/upsert/`RETURNING` semantics are covered off-worker.

use serde::Deserialize;
use uuid::Uuid;
use worker::{D1Database, D1PreparedStatement, D1Type, Error, Result, wasm_bindgen::JsValue};

use super::crypto::{random_token, sha256};
use super::dto::{Identity, SessionRow, User};
use super::provider::Profile;

pub const SESSION_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// The sliding expiry only writes when the last touch is this old, so a
/// busy session does not update D1 on every request.
const SESSION_TOUCH_INTERVAL_MS: i64 = 60 * 60 * 1000;
/// How long a started OAuth flow may be completed.
pub const FLOW_TTL_MS: i64 = 10 * 60 * 1000;
/// How long a started device flow may be approved and redeemed.
pub const DEVICE_TTL_MS: i64 = 10 * 60 * 1000;
/// The polling interval the device token endpoint advertises (RFC 8628).
pub const DEVICE_INTERVAL_SECS: i64 = 5;
pub(crate) const MAX_USER_AGENT_CHARS: usize = 400;
/// Safety valve bounding pending flows: `start` is unauthenticated, so without
/// a cap a caller could grow `auth_flows` without limit between cleanups. The
/// conditional insert refuses new flows once the table is full; a real
/// deployment should also rate-limit `start` at the edge.
const MAX_PENDING_FLOWS: i64 = 10_000;
/// The same valve for device flows: `device/start` is unauthenticated too.
const MAX_PENDING_DEVICE_FLOWS: i64 = 10_000;

/// Current wall clock as Unix milliseconds.
#[allow(clippy::cast_possible_wrap)]
pub fn now_millis() -> i64 {
    worker::Date::now().as_millis() as i64
}

fn new_id() -> Uuid {
    Uuid::now_v7()
}

/// A bound SQL parameter, neutral between the D1 JS bridge and native SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Param {
    Text(String),
    Blob(Vec<u8>),
    Int(i64),
    Null,
}

/// One SQL statement with its bound parameters, in placeholder order.
pub(crate) struct Statement {
    pub sql: &'static str,
    pub params: Vec<Param>,
}

impl Statement {
    const fn new(sql: &'static str, params: Vec<Param>) -> Self {
        Self { sql, params }
    }
}

fn text(value: &str) -> Param {
    Param::Text(value.to_owned())
}

fn blob(value: &[u8]) -> Param {
    Param::Blob(value.to_vec())
}

fn uuid_blob(value: &Uuid) -> Param {
    blob(value.as_bytes())
}

fn optional_text(value: Option<&str>) -> Param {
    value.map_or(Param::Null, text)
}

fn optional_uuid_blob(value: Option<&Uuid>) -> Param {
    value.map_or(Param::Null, uuid_blob)
}

const fn integer(value: i64) -> Param {
    Param::Int(value)
}

#[allow(clippy::cast_precision_loss)]
fn js_param(param: &Param) -> JsValue {
    match param {
        Param::Text(value) => JsValue::from_str(value),
        Param::Blob(value) => JsValue::from(&D1Type::Blob(value)),
        Param::Int(value) => JsValue::from_f64(*value as f64),
        Param::Null => JsValue::NULL,
    }
}

fn prepare(db: &D1Database, statement: &Statement) -> Result<D1PreparedStatement> {
    let values: Vec<JsValue> = statement.params.iter().map(js_param).collect();
    db.prepare(statement.sql).bind(&values)
}

fn prepare_all(db: &D1Database, statements: &[Statement]) -> Result<Vec<D1PreparedStatement>> {
    statements
        .iter()
        .map(|statement| prepare(db, statement))
        .collect()
}

/// A live session and the account it belongs to.
#[derive(Debug)]
pub struct LoadedSession {
    pub user: User,
    pub session: SessionRow,
}

/// The flat join row behind [`load`]; aliased columns keep the session and
/// user fields apart.
#[derive(Debug, Deserialize)]
struct SessionJoinRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    session_id: Uuid,
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    user_id: Uuid,
    session_created_at: i64,
    last_seen_at: i64,
    expires_at: i64,
    user_agent: Option<String>,
    display_name: String,
    avatar_url: Option<String>,
    user_created_at: i64,
}

/// The owning user an identity upsert reports through `RETURNING user_id`.
#[derive(Debug, Deserialize)]
struct OwnerRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    user_id: Uuid,
}

#[derive(Debug, Deserialize)]
struct RoleRow {
    role: String,
}

#[derive(Debug, Deserialize)]
struct RoleFlagRow {
    has_role: i64,
}

/// A freshly minted session; the raw token only ever reaches the cookie.
#[derive(Debug)]
pub struct CreatedSession {
    pub token: String,
    pub expires_at: i64,
}

/// The outcome of attaching an identity to the signed-in account. A refresh
/// of an already-owned identity and a brand-new link both report `Linked`.
#[derive(Debug, PartialEq, Eq)]
pub enum LinkResult {
    Linked,
    Conflict,
}

fn load_statement(token_hash: &[u8], now: i64) -> Statement {
    Statement::new(
        "SELECT
           s.id AS session_id, s.user_id,
           s.created_at AS session_created_at, s.last_seen_at, s.expires_at,
           s.user_agent,
           u.display_name, u.avatar_url,
           u.created_at AS user_created_at
         FROM sessions s
         JOIN users u ON u.id = s.user_id
         WHERE s.token_hash = ? AND s.expires_at > ?
         LIMIT 1",
        vec![blob(token_hash), integer(now)],
    )
}

fn touch_statement(session_id: &Uuid, last_seen_at: i64, expires_at: i64) -> Statement {
    Statement::new(
        "UPDATE sessions SET last_seen_at = ?, expires_at = ? WHERE id = ?",
        vec![
            integer(last_seen_at),
            integer(expires_at),
            uuid_blob(session_id),
        ],
    )
}

/// Look up a session by its raw cookie token, sliding its expiry forward.
pub async fn load(db: &D1Database, token: &str, now: i64) -> Result<Option<LoadedSession>> {
    let row: Option<SessionJoinRow> = prepare(db, &load_statement(&sha256(token), now))?
        .first(None)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };

    let mut last_seen_at = row.last_seen_at;
    let mut expires_at = row.expires_at;
    if now - last_seen_at >= SESSION_TOUCH_INTERVAL_MS {
        last_seen_at = now;
        expires_at = now + SESSION_TTL_MS;
        prepare(
            db,
            &touch_statement(&row.session_id, last_seen_at, expires_at),
        )?
        .run()
        .await?;
    }

    Ok(Some(LoadedSession {
        user: User {
            id: row.user_id,
            display_name: row.display_name,
            avatar_url: row.avatar_url,
            created_at: row.user_created_at,
        },
        session: SessionRow {
            id: row.session_id,
            created_at: row.session_created_at,
            last_seen_at,
            expires_at,
            user_agent: row.user_agent,
        },
    }))
}

pub async fn list_identities(db: &D1Database, user_id: &Uuid) -> Result<Vec<Identity>> {
    let statement = Statement::new(
        "SELECT provider, username, display_name, avatar_url, created_at
           FROM identities
          WHERE user_id = ?
          ORDER BY created_at ASC",
        vec![uuid_blob(user_id)],
    );
    prepare(db, &statement)?.all().await?.results()
}

fn list_roles_statement(user_id: &Uuid) -> Statement {
    Statement::new(
        "SELECT role FROM user_roles WHERE user_id = ? ORDER BY role",
        vec![uuid_blob(user_id)],
    )
}

pub async fn list_roles(db: &D1Database, user_id: &Uuid) -> Result<Vec<String>> {
    let rows: Vec<RoleRow> = prepare(db, &list_roles_statement(user_id))?
        .all()
        .await?
        .results()?;
    Ok(rows.into_iter().map(|row| row.role).collect())
}

fn has_role_statement(user_id: &Uuid, role: &str) -> Statement {
    Statement::new(
        "SELECT EXISTS (
           SELECT 1 FROM user_roles WHERE user_id = ? AND role = ?
         ) AS has_role",
        vec![uuid_blob(user_id), text(role)],
    )
}

pub async fn has_role(db: &D1Database, user_id: &Uuid, role: &str) -> Result<bool> {
    let row: Option<RoleFlagRow> = prepare(db, &has_role_statement(user_id, role))?
        .first(None)
        .await?;
    Ok(row.is_some_and(|row| row.has_role != 0))
}

pub async fn list_sessions(db: &D1Database, user_id: &Uuid, now: i64) -> Result<Vec<SessionRow>> {
    let statement = Statement::new(
        "SELECT id, created_at, last_seen_at, expires_at, user_agent
           FROM sessions
          WHERE user_id = ? AND expires_at > ?
          ORDER BY last_seen_at DESC",
        vec![uuid_blob(user_id), integer(now)],
    );
    prepare(db, &statement)?.all().await?.results()
}

/// Delete one of the user's own sessions; `false` means no such row, so a
/// foreign or already-revoked id reports 404 without leaking which.
pub async fn revoke(db: &D1Database, user_id: &Uuid, session_id: &Uuid) -> Result<bool> {
    let statement = Statement::new(
        "DELETE FROM sessions WHERE id = ? AND user_id = ?",
        vec![uuid_blob(session_id), uuid_blob(user_id)],
    );
    let result = prepare(db, &statement)?.run().await?;
    Ok(result.meta()?.and_then(|meta| meta.changes).unwrap_or(0) > 0)
}

pub async fn delete_by_token(db: &D1Database, token: &str) -> Result<()> {
    let statement = Statement::new(
        "DELETE FROM sessions WHERE token_hash = ?",
        vec![blob(&sha256(token))],
    );
    prepare(db, &statement)?.run().await?;
    Ok(())
}

fn insert_session_statement(
    id: &Uuid,
    token_hash: &[u8],
    user_id: &Uuid,
    now: i64,
    expires_at: i64,
    user_agent: Option<&str>,
) -> Statement {
    Statement::new(
        "INSERT INTO sessions
           (id, token_hash, user_id, created_at, last_seen_at, expires_at, user_agent)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        vec![
            uuid_blob(id),
            blob(token_hash),
            uuid_blob(user_id),
            integer(now),
            integer(now),
            integer(expires_at),
            optional_text(user_agent),
        ],
    )
}

/// Create a browser session and return the raw token for its cookie.
pub async fn create_session(
    db: &D1Database,
    user_id: Uuid,
    user_agent: Option<&str>,
) -> Result<CreatedSession> {
    let token = random_token(32)?;
    let token_hash = sha256(&token);
    let now = now_millis();
    let expires_at = now + SESSION_TTL_MS;
    let user_agent =
        user_agent.map(|value| value.chars().take(MAX_USER_AGENT_CHARS).collect::<String>());

    prepare(
        db,
        &insert_session_statement(
            &new_id(),
            &token_hash,
            &user_id,
            now,
            expires_at,
            user_agent.as_deref(),
        ),
    )?
    .run()
    .await?;

    Ok(CreatedSession { token, expires_at })
}

/// The three statements of a sign-in, run as one D1 batch (an implicit write
/// transaction). The conditional user insert and the identity upsert serialize
/// concurrent first sign-ins, so a loser never orphans a user row; the upsert's
/// `RETURNING` reports the owner whether the account is new or pre-existing.
fn sign_in_statements(
    provider: &str,
    profile: &Profile,
    now: i64,
    user_id: &Uuid,
    identity_id: &Uuid,
) -> [Statement; 3] {
    [
        Statement::new(
            "INSERT INTO users (id, display_name, avatar_url, created_at, updated_at)
             SELECT ?1, ?2, ?3, ?4, ?4
             WHERE NOT EXISTS (
               SELECT 1 FROM identities WHERE provider = ?5 AND provider_user_id = ?6
             )",
            vec![
                uuid_blob(user_id),
                text(&profile.display_name),
                optional_text(profile.avatar_url.as_deref()),
                integer(now),
                text(provider),
                text(&profile.provider_user_id),
            ],
        ),
        Statement::new(
            "INSERT INTO identities
               (id, user_id, provider, provider_user_id, username, display_name,
                email, email_verified, avatar_url, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
             ON CONFLICT (provider, provider_user_id) DO UPDATE SET
               username = excluded.username, display_name = excluded.display_name,
               email = excluded.email, email_verified = excluded.email_verified,
               avatar_url = excluded.avatar_url, updated_at = excluded.updated_at
             RETURNING user_id",
            vec![
                uuid_blob(identity_id),
                uuid_blob(user_id),
                text(provider),
                text(&profile.provider_user_id),
                optional_text(profile.username.as_deref()),
                text(&profile.display_name),
                optional_text(profile.email.as_deref()),
                integer(i64::from(profile.email_verified)),
                optional_text(profile.avatar_url.as_deref()),
                integer(now),
            ],
        ),
        // Refresh the account's cached presentation profile from this sign-in.
        Statement::new(
            "UPDATE users SET display_name = ?1, avatar_url = ?2, updated_at = ?3
             WHERE id = (
               SELECT user_id FROM identities WHERE provider = ?4 AND provider_user_id = ?5
             )",
            vec![
                text(&profile.display_name),
                optional_text(profile.avatar_url.as_deref()),
                integer(now),
                text(provider),
                text(&profile.provider_user_id),
            ],
        ),
    ]
}

/// Resolve a provider identity to a user, creating the account on first
/// sign-in, in one atomic batch.
pub async fn sign_in(db: &D1Database, provider: &str, profile: &Profile) -> Result<Uuid> {
    let now = now_millis();
    let statements = sign_in_statements(provider, profile, now, &new_id(), &new_id());
    let results = db.batch(prepare_all(db, &statements)?).await?;
    let owner: OwnerRow = results
        .get(1)
        .ok_or_else(storage_failure)?
        .results::<OwnerRow>()?
        .into_iter()
        .next()
        .ok_or_else(storage_failure)?;
    Ok(owner.user_id)
}

/// Upsert onto this account. On conflict the `DO UPDATE` guard refreshes the
/// identity only when we already own it; a foreign owner skips the row, so
/// `RETURNING` is empty and the link conflicts. One statement, no read-then-write
/// race.
fn link_statement(
    user_id: &Uuid,
    provider: &str,
    profile: &Profile,
    now: i64,
    identity_id: &Uuid,
) -> Statement {
    Statement::new(
        "INSERT INTO identities
           (id, user_id, provider, provider_user_id, username, display_name,
            email, email_verified, avatar_url, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
         ON CONFLICT (provider, provider_user_id) DO UPDATE SET
           username = excluded.username, display_name = excluded.display_name,
           email = excluded.email, email_verified = excluded.email_verified,
           avatar_url = excluded.avatar_url, updated_at = excluded.updated_at
         WHERE identities.user_id = ?2
         RETURNING user_id",
        vec![
            uuid_blob(identity_id),
            uuid_blob(user_id),
            text(provider),
            text(&profile.provider_user_id),
            optional_text(profile.username.as_deref()),
            text(&profile.display_name),
            optional_text(profile.email.as_deref()),
            integer(i64::from(profile.email_verified)),
            optional_text(profile.avatar_url.as_deref()),
            integer(now),
        ],
    )
}

/// Attach another provider identity to the signed-in account.
pub async fn link_identity(
    db: &D1Database,
    user_id: &Uuid,
    provider: &str,
    profile: &Profile,
) -> Result<LinkResult> {
    let now = now_millis();
    let owner: Option<OwnerRow> = prepare(
        db,
        &link_statement(user_id, provider, profile, now, &new_id()),
    )?
    .first(None)
    .await?;
    Ok(match owner {
        Some(row) if row.user_id == *user_id => LinkResult::Linked,
        _ => LinkResult::Conflict,
    })
}

/// Expired rows are cleaned opportunistically when a flow starts or ends, and
/// by the scheduled trigger so they are reclaimed even without auth traffic.
fn cleanup_statements(now: i64) -> [Statement; 3] {
    [
        Statement::new(
            "DELETE FROM sessions WHERE expires_at <= ?",
            vec![integer(now)],
        ),
        Statement::new(
            "DELETE FROM auth_flows WHERE expires_at <= ?",
            vec![integer(now)],
        ),
        Statement::new(
            "DELETE FROM device_flows WHERE expires_at <= ?",
            vec![integer(now)],
        ),
    ]
}

pub async fn cleanup(db: &D1Database, now: i64) -> Result<()> {
    db.batch(prepare_all(db, &cleanup_statements(now))?).await?;
    Ok(())
}

pub struct NewFlow<'a> {
    pub state_hash: &'a [u8],
    pub provider: &'a str,
    pub code_verifier: &'a str,
    pub redirect_uri: &'a str,
    pub mode: &'a str,
    pub link_user_id: Option<Uuid>,
    /// Site-relative path the callback redirects to after a login; `None`
    /// keeps the default `/account`.
    pub next_path: Option<&'a str>,
    pub created_at: i64,
    pub expires_at: i64,
}

/// Insert a flow only while the table is below `cap`; the conditional `SELECT`
/// makes the bound a single atomic statement rather than a read-then-write.
fn create_flow_statement(flow: &NewFlow<'_>, cap: i64) -> Statement {
    Statement::new(
        "INSERT INTO auth_flows
           (state_hash, provider, code_verifier, redirect_uri, mode, link_user_id,
            next_path, created_at, expires_at)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9
         WHERE (SELECT COUNT(*) FROM auth_flows) < ?10",
        vec![
            blob(flow.state_hash),
            text(flow.provider),
            text(flow.code_verifier),
            text(flow.redirect_uri),
            text(flow.mode),
            optional_uuid_blob(flow.link_user_id.as_ref()),
            optional_text(flow.next_path),
            integer(flow.created_at),
            integer(flow.expires_at),
            integer(cap),
        ],
    )
}

/// Persist a started flow. `false` means the pending-flow cap was reached and
/// no row was written, so the caller can refuse the start instead of growing
/// the table without bound.
pub async fn create_flow(db: &D1Database, flow: &NewFlow<'_>) -> Result<bool> {
    let result = prepare(db, &create_flow_statement(flow, MAX_PENDING_FLOWS))?
        .run()
        .await?;
    Ok(result.meta()?.and_then(|meta| meta.changes).unwrap_or(0) > 0)
}

#[derive(Debug, Deserialize)]
pub struct AuthFlowRow {
    pub code_verifier: String,
    pub redirect_uri: String,
    pub mode: String,
    #[serde(with = "uuid::serde::bytes::option")]
    pub link_user_id: Option<Uuid>,
    pub next_path: Option<String>,
    pub expires_at: i64,
}

fn consume_flow_statement(state_hash: &[u8], provider: &str) -> Statement {
    Statement::new(
        "DELETE FROM auth_flows
          WHERE state_hash = ? AND provider = ?
          RETURNING code_verifier, redirect_uri, mode, link_user_id, next_path, expires_at",
        vec![blob(state_hash), text(provider)],
    )
}

/// Flows are single-use: the row is deleted even when it has expired. The
/// delete is the consumption point, so concurrent callbacks cannot both
/// observe the same flow, and a flow started for one provider cannot be
/// redeemed at another's callback.
pub async fn consume_flow(
    db: &D1Database,
    state_hash: &[u8],
    provider: &str,
    now: i64,
) -> Result<Option<AuthFlowRow>> {
    let mut rows = prepare(db, &consume_flow_statement(state_hash, provider))?
        .all()
        .await?
        .results::<AuthFlowRow>()?;
    Ok(rows.pop().filter(|flow| flow.expires_at > now))
}

pub async fn delete_flow(db: &D1Database, state_hash: &[u8]) -> Result<()> {
    let statement = Statement::new(
        "DELETE FROM auth_flows WHERE state_hash = ?",
        vec![blob(state_hash)],
    );
    prepare(db, &statement)?.run().await?;
    Ok(())
}

/// Read one account row; the device token endpoint reports the user behind
/// the session it mints.
pub async fn load_user(db: &D1Database, user_id: &Uuid) -> Result<Option<User>> {
    let statement = Statement::new(
        "SELECT id, display_name, avatar_url, created_at FROM users WHERE id = ?",
        vec![uuid_blob(user_id)],
    );
    prepare(db, &statement)?.first(None).await
}

/// A started device flow (`sekai auth login`). The CLI holds the raw device
/// code; D1 stores only its hash, plus the short user code the browser
/// approves and the client label shown on the approval page.
pub struct NewDeviceFlow<'a> {
    pub device_code_hash: &'a [u8],
    pub user_code: &'a str,
    pub client: Option<&'a str>,
    pub created_at: i64,
    pub expires_at: i64,
}

/// Insert a device flow only while the table is below `cap`. A user-code
/// collision also writes nothing (`ON CONFLICT DO NOTHING`), so the caller
/// can retry with a fresh code; the device-code hash is 256 random bits and
/// never collides in practice.
fn create_device_flow_statement(flow: &NewDeviceFlow<'_>, cap: i64) -> Statement {
    Statement::new(
        "INSERT INTO device_flows
           (device_code_hash, user_code, client, created_at, expires_at)
         SELECT ?1, ?2, ?3, ?4, ?5
         WHERE (SELECT COUNT(*) FROM device_flows) < ?6
         ON CONFLICT (user_code) DO NOTHING",
        vec![
            blob(flow.device_code_hash),
            text(flow.user_code),
            optional_text(flow.client),
            integer(flow.created_at),
            integer(flow.expires_at),
            integer(cap),
        ],
    )
}

/// Persist a started device flow. `false` means the pending-flow cap was
/// reached or the user code collided; no row was written either way.
pub async fn create_device_flow(db: &D1Database, flow: &NewDeviceFlow<'_>) -> Result<bool> {
    let result = prepare(
        db,
        &create_device_flow_statement(flow, MAX_PENDING_DEVICE_FLOWS),
    )?
    .run()
    .await?;
    Ok(result.meta()?.and_then(|meta| meta.changes).unwrap_or(0) > 0)
}

/// A device flow row: `user_id` is `None` while pending and the approving
/// account once approved. The client label rides the consume path only.
#[derive(Debug, Deserialize)]
pub struct DeviceFlowRow {
    #[serde(with = "uuid::serde::bytes::option")]
    pub user_id: Option<Uuid>,
    pub expires_at: i64,
}

fn device_flow_by_hash_statement(device_code_hash: &[u8]) -> Statement {
    Statement::new(
        "SELECT user_id, expires_at FROM device_flows WHERE device_code_hash = ?",
        vec![blob(device_code_hash)],
    )
}

fn device_flow_by_user_code_statement(user_code: &str) -> Statement {
    Statement::new(
        "SELECT user_id, expires_at FROM device_flows WHERE user_code = ?",
        vec![text(user_code)],
    )
}

/// Look up a device flow by the hash of the CLI's device code.
pub async fn load_device_flow(
    db: &D1Database,
    device_code_hash: &[u8],
) -> Result<Option<DeviceFlowRow>> {
    prepare(db, &device_flow_by_hash_statement(device_code_hash))?
        .first(None)
        .await
}

/// Delete a device flow; the token endpoint reclaims expired rows it sees.
pub async fn delete_device_flow(db: &D1Database, device_code_hash: &[u8]) -> Result<()> {
    let statement = Statement::new(
        "DELETE FROM device_flows WHERE device_code_hash = ?",
        vec![blob(device_code_hash)],
    );
    prepare(db, &statement)?.run().await?;
    Ok(())
}

/// The outcome of approving a device flow.
#[derive(Debug, PartialEq, Eq)]
pub enum ApproveOutcome {
    /// The flow now names this account (a repeat approval by the same
    /// account is idempotent).
    Approved,
    /// No flow carries this user code.
    NotFound,
    /// The flow expired before approval.
    Expired,
    /// Another account already approved the flow.
    Conflict,
}

/// Approve a pending flow for `user_id`. The conditional update is the
/// serialization point: a pending flow binds to its first approver, a
/// repeat approval by the same account succeeds, and a foreign account
/// never steals an approved flow.
fn approve_device_flow_statement(user_code: &str, user_id: &Uuid, now: i64) -> Statement {
    Statement::new(
        "UPDATE device_flows SET user_id = ?1
          WHERE user_code = ?2 AND expires_at > ?3
            AND (user_id IS NULL OR user_id = ?1)
          RETURNING user_id",
        vec![uuid_blob(user_id), text(user_code), integer(now)],
    )
}

pub async fn approve_device_flow(
    db: &D1Database,
    user_code: &str,
    user_id: &Uuid,
    now: i64,
) -> Result<ApproveOutcome> {
    let updated: Option<OwnerRow> =
        prepare(db, &approve_device_flow_statement(user_code, user_id, now))?
            .first(None)
            .await?;
    if updated.is_some() {
        return Ok(ApproveOutcome::Approved);
    }
    // The update matched nothing: distinguish an unknown code, an expired
    // flow, and an approval owned by another account.
    let Some(flow) = prepare(db, &device_flow_by_user_code_statement(user_code))?
        .first::<DeviceFlowRow>(None)
        .await?
    else {
        return Ok(ApproveOutcome::NotFound);
    };
    if flow.expires_at <= now {
        return Ok(ApproveOutcome::Expired);
    }
    Ok(if flow.user_id == Some(*user_id) {
        ApproveOutcome::Approved
    } else {
        ApproveOutcome::Conflict
    })
}

/// An approved device flow consumed by the token endpoint.
#[derive(Debug, Deserialize)]
pub struct ApprovedDevice {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    pub user_id: Uuid,
    pub client: Option<String>,
}

/// Device flows are single-use: only an approved row is deleted and
/// returned, so concurrent polls cannot both mint a session, and a pending
/// flow stays intact for its next poll.
fn consume_device_flow_statement(device_code_hash: &[u8]) -> Statement {
    Statement::new(
        "DELETE FROM device_flows
          WHERE device_code_hash = ? AND user_id IS NOT NULL
          RETURNING user_id, client",
        vec![blob(device_code_hash)],
    )
}

pub async fn consume_device_flow(
    db: &D1Database,
    device_code_hash: &[u8],
) -> Result<Option<ApprovedDevice>> {
    let mut rows = prepare(db, &consume_device_flow_statement(device_code_hash))?
        .all()
        .await?
        .results::<ApprovedDevice>()?;
    Ok(rows.pop())
}

/// A malformed batch response is a storage failure; D1 always answers one
/// result per statement and the upsert always returns its owner.
fn storage_failure() -> Error {
    Error::RustError("D1 returned an unexpected identity result".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use sqlx::sqlite::{SqliteArguments, SqlitePool, SqlitePoolOptions};
    use sqlx::{Column, Row, Sqlite, TypeInfo};

    /// The deployed schema, applied verbatim so the tests exercise the real
    /// tables, constraints, and indexes.
    const SCHEMA: &[&str] = &[
        include_str!("../../../migrations/0002_auth.sql"),
        include_str!("../../../migrations/0004_device_auth.sql"),
        include_str!("../../../migrations/0013_user_roles.sql"),
    ];

    async fn pool() -> SqlitePool {
        // One connection keeps the whole test on a single in-memory database.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        // `raw_sql` runs the whole script (comments and all) as SQLite parses it.
        for &migration in SCHEMA {
            sqlx::raw_sql(migration).execute(&pool).await.unwrap();
        }
        pool
    }

    fn bind(statement: &Statement) -> sqlx::query::Query<'static, Sqlite, SqliteArguments> {
        let mut query = sqlx::query(statement.sql);
        for param in &statement.params {
            query = match param {
                Param::Text(value) => query.bind(value.clone()),
                Param::Blob(value) => query.bind(value.clone()),
                Param::Int(value) => query.bind(*value),
                Param::Null => query.bind(Option::<String>::None),
            };
        }
        query
    }

    /// Render a row as the JSON shape D1 returns (BLOBs become byte arrays),
    /// so the production `Deserialize` rows are exercised unchanged.
    fn row_json(row: &sqlx::sqlite::SqliteRow) -> Value {
        let mut map = serde_json::Map::new();
        for (index, column) in row.columns().iter().enumerate() {
            let value = match column.type_info().name().to_ascii_uppercase().as_str() {
                "BLOB" => row
                    .try_get::<Option<Vec<u8>>, _>(index)
                    .unwrap()
                    .map_or(Value::Null, |bytes| {
                        Value::Array(bytes.into_iter().map(Value::from).collect())
                    }),
                "TEXT" => row
                    .try_get::<Option<String>, _>(index)
                    .unwrap()
                    .map_or(Value::Null, Value::String),
                "INTEGER" => row
                    .try_get::<Option<i64>, _>(index)
                    .unwrap()
                    .map_or(Value::Null, Value::from),
                _ => Value::Null,
            };
            map.insert(column.name().to_owned(), value);
        }
        Value::Object(map)
    }

    async fn exec(pool: &SqlitePool, statement: &Statement) -> Vec<Value> {
        bind(statement)
            .fetch_all(pool)
            .await
            .unwrap()
            .iter()
            .map(row_json)
            .collect()
    }

    /// Run statements as one transaction, mirroring a D1 batch, and return
    /// each statement's rows in order.
    async fn exec_batch(pool: &SqlitePool, statements: &[Statement]) -> Vec<Vec<Value>> {
        let mut tx = pool.begin().await.unwrap();
        let mut results = Vec::new();
        for statement in statements {
            let rows = bind(statement).fetch_all(&mut *tx).await.unwrap();
            results.push(rows.iter().map(row_json).collect());
        }
        tx.commit().await.unwrap();
        results
    }

    async fn count(pool: &SqlitePool, query: &'static str) -> i64 {
        sqlx::query(query)
            .fetch_one(pool)
            .await
            .unwrap()
            .try_get::<i64, _>("n")
            .unwrap()
    }

    fn profile(provider_user_id: &str, username: &str) -> Profile {
        Profile {
            provider_user_id: provider_user_id.to_owned(),
            username: Some(username.to_owned()),
            display_name: username.to_owned(),
            avatar_url: None,
            email: None,
            email_verified: false,
        }
    }

    async fn seed_user(pool: &SqlitePool, id: &Uuid, name: &str) {
        sqlx::query(
            "INSERT INTO users (id, display_name, avatar_url, created_at, updated_at)
             VALUES (?, ?, NULL, 1, 1)",
        )
        .bind(id.as_bytes().to_vec())
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn seed_identity(
        pool: &SqlitePool,
        user_id: &Uuid,
        provider_user_id: &str,
        username: &str,
    ) {
        sqlx::query(
            "INSERT INTO identities
               (id, user_id, provider, provider_user_id, username, display_name,
                email, email_verified, avatar_url, created_at, updated_at)
             VALUES (?, ?, 'discord', ?, ?, ?, NULL, 0, NULL, 1, 1)",
        )
        .bind(new_id().as_bytes().to_vec())
        .bind(user_id.as_bytes().to_vec())
        .bind(provider_user_id)
        .bind(username)
        .bind(username)
        .execute(pool)
        .await
        .unwrap();
    }

    fn owner_of(rows: &[Value]) -> Uuid {
        let row: OwnerRow = serde_json::from_value(rows[0].clone()).unwrap();
        row.user_id
    }

    #[test]
    fn generates_uuid_v7_ids() {
        let id = new_id();
        assert_eq!(id.get_version_num(), 7);
        assert_eq!(id.as_bytes().len(), 16);
    }

    #[tokio::test]
    async fn sign_in_returns_the_existing_owner_without_a_new_user() {
        let pool = pool().await;
        let owner = new_id();
        seed_user(&pool, &owner, "A").await;
        seed_identity(&pool, &owner, "111", "a").await;

        let candidate = new_id();
        let statements =
            sign_in_statements("discord", &profile("111", "a2"), 2, &candidate, &new_id());
        let results = exec_batch(&pool, &statements).await;

        assert_eq!(owner_of(&results[1]), owner);
        assert_eq!(count(&pool, "SELECT COUNT(*) AS n FROM users").await, 1);
        let username: String =
            sqlx::query("SELECT username FROM identities WHERE provider_user_id = '111'")
                .fetch_one(&pool)
                .await
                .unwrap()
                .try_get("username")
                .unwrap();
        assert_eq!(username, "a2");
    }

    #[tokio::test]
    async fn sign_in_creates_the_account_on_first_login() {
        let pool = pool().await;
        let candidate = new_id();
        let statements =
            sign_in_statements("discord", &profile("222", "b"), 3, &candidate, &new_id());
        let results = exec_batch(&pool, &statements).await;

        assert_eq!(owner_of(&results[1]), candidate);
        assert_eq!(count(&pool, "SELECT COUNT(*) AS n FROM users").await, 1);
        assert_eq!(
            count(&pool, "SELECT COUNT(*) AS n FROM identities").await,
            1
        );
    }

    #[tokio::test]
    async fn lists_roles_and_checks_role_membership() {
        let pool = pool().await;
        let user = new_id();
        let granter = new_id();
        seed_user(&pool, &user, "A").await;
        seed_user(&pool, &granter, "B").await;
        for role in ["editor", "admin"] {
            sqlx::query(
                "INSERT INTO user_roles (user_id, role, granted_by, granted_at, reason)
                 VALUES (?, ?, ?, 10, 'test')",
            )
            .bind(user.as_bytes().to_vec())
            .bind(role)
            .bind(granter.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        }

        let rows = exec(&pool, &list_roles_statement(&user)).await;
        let roles: Vec<String> = rows
            .into_iter()
            .map(|row| serde_json::from_value::<RoleRow>(row).unwrap().role)
            .collect();
        assert_eq!(roles, ["admin", "editor"]);

        let admin = bind(&has_role_statement(&user, "admin"))
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(admin.try_get::<i64, _>("has_role").unwrap(), 1);

        let missing = bind(&has_role_statement(&user, "moderator"))
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(missing.try_get::<i64, _>("has_role").unwrap(), 0);
    }

    #[tokio::test]
    async fn concurrent_first_sign_ins_never_orphan_a_user() {
        let pool = pool().await;
        let winner = new_id();
        let first = sign_in_statements("discord", &profile("333", "c"), 4, &winner, &new_id());
        let first_results = exec_batch(&pool, &first).await;
        assert_eq!(owner_of(&first_results[1]), winner);

        // The loser's conditional insert sees the winner's identity and skips.
        let loser = new_id();
        let second = sign_in_statements("discord", &profile("333", "c"), 5, &loser, &new_id());
        let second_results = exec_batch(&pool, &second).await;
        assert_eq!(owner_of(&second_results[1]), winner);
        assert_eq!(count(&pool, "SELECT COUNT(*) AS n FROM users").await, 1);
    }

    #[tokio::test]
    async fn link_attaches_a_new_identity_and_refreshes_a_owned_one() {
        let pool = pool().await;
        let user = new_id();
        seed_user(&pool, &user, "A").await;

        let rows = exec(
            &pool,
            &link_statement(&user, "discord", &profile("444", "d"), 6, &new_id()),
        )
        .await;
        assert_eq!(owner_of(&rows), user);

        let again = exec(
            &pool,
            &link_statement(&user, "discord", &profile("444", "d2"), 7, &new_id()),
        )
        .await;
        assert_eq!(owner_of(&again), user);
        assert_eq!(
            count(&pool, "SELECT COUNT(*) AS n FROM identities").await,
            1
        );
    }

    #[tokio::test]
    async fn link_refuses_an_identity_owned_by_another_user() {
        let pool = pool().await;
        let owner = new_id();
        let attacker = new_id();
        seed_user(&pool, &owner, "A").await;
        seed_user(&pool, &attacker, "B").await;
        seed_identity(&pool, &owner, "555", "victim").await;

        let rows = exec(
            &pool,
            &link_statement(&attacker, "discord", &profile("555", "evil"), 8, &new_id()),
        )
        .await;
        assert_eq!(
            rows,
            Vec::<Value>::new(),
            "a foreign-owned identity must not link"
        );

        let username: String =
            sqlx::query("SELECT username FROM identities WHERE provider_user_id = '555'")
                .fetch_one(&pool)
                .await
                .unwrap()
                .try_get("username")
                .unwrap();
        assert_eq!(username, "victim");
    }

    fn flow<'a>(
        state_hash: &'a [u8],
        provider: &'a str,
        mode: &'a str,
        link_user_id: Option<Uuid>,
        expires_at: i64,
    ) -> NewFlow<'a> {
        NewFlow {
            state_hash,
            provider,
            code_verifier: "verifier",
            redirect_uri: "https://example.com/api/auth/discord/callback",
            mode,
            link_user_id,
            next_path: None,
            created_at: 1,
            expires_at,
        }
    }

    #[tokio::test]
    async fn create_flow_stops_at_the_pending_cap() {
        let pool = pool().await;
        let first = create_flow_statement(&flow(&sha256("s1"), "discord", "login", None, 100), 1);
        assert_eq!(exec(&pool, &first).await.len(), 0);
        assert_eq!(
            count(&pool, "SELECT COUNT(*) AS n FROM auth_flows").await,
            1
        );

        // Table is at the cap: the conditional insert writes nothing.
        let second = create_flow_statement(&flow(&sha256("s2"), "discord", "login", None, 100), 1);
        exec(&pool, &second).await;
        assert_eq!(
            count(&pool, "SELECT COUNT(*) AS n FROM auth_flows").await,
            1
        );
    }

    #[tokio::test]
    async fn schema_rejects_a_link_flow_without_a_target() {
        let pool = pool().await;
        let result = sqlx::query(
            "INSERT INTO auth_flows
               (state_hash, provider, code_verifier, redirect_uri, mode, link_user_id, created_at, expires_at)
             VALUES (?, 'discord', 'v', 'r', 'link', NULL, 1, 100)",
        )
        .bind(sha256("bad").to_vec())
        .execute(&pool)
        .await;
        assert!(
            result.is_err(),
            "CHECK ((mode = 'link') = (link_user_id IS NOT NULL)) must hold"
        );
    }

    #[tokio::test]
    async fn consume_flow_is_single_use_and_provider_bound() {
        let pool = pool().await;
        let state_hash = sha256("state");
        exec(
            &pool,
            &create_flow_statement(&flow(&state_hash, "discord", "login", None, 100), 10),
        )
        .await;

        // A different provider cannot redeem the flow, and leaves it intact.
        assert_eq!(
            exec(&pool, &consume_flow_statement(&state_hash, "github")).await,
            Vec::<Value>::new()
        );
        assert_eq!(
            count(&pool, "SELECT COUNT(*) AS n FROM auth_flows").await,
            1
        );

        let rows = exec(&pool, &consume_flow_statement(&state_hash, "discord")).await;
        let row: AuthFlowRow = serde_json::from_value(rows[0].clone()).unwrap();
        assert_eq!(row.code_verifier, "verifier");
        assert_eq!(row.mode, "login");
        assert_eq!(row.link_user_id, None);

        // Consumed: a replay finds nothing.
        assert_eq!(
            exec(&pool, &consume_flow_statement(&state_hash, "discord")).await,
            Vec::<Value>::new()
        );
        assert_eq!(
            count(&pool, "SELECT COUNT(*) AS n FROM auth_flows").await,
            0
        );
    }

    #[tokio::test]
    async fn consume_flow_deletes_an_expired_row_but_reports_it_expired() {
        let pool = pool().await;
        let state_hash = sha256("expired");
        exec(
            &pool,
            &create_flow_statement(&flow(&state_hash, "discord", "login", None, 5), 10),
        )
        .await;

        let rows = exec(&pool, &consume_flow_statement(&state_hash, "discord")).await;
        let row: AuthFlowRow = serde_json::from_value(rows[0].clone()).unwrap();
        // Production filters `expires_at > now`, so this row is rejected...
        assert!(row.expires_at <= 10);
        // ...but it is still deleted, so it cannot be retried.
        assert_eq!(
            count(&pool, "SELECT COUNT(*) AS n FROM auth_flows").await,
            0
        );
    }

    #[tokio::test]
    async fn link_flow_round_trips_its_target() {
        let pool = pool().await;
        let user = new_id();
        seed_user(&pool, &user, "A").await;
        let state_hash = sha256("link");
        exec(
            &pool,
            &create_flow_statement(&flow(&state_hash, "discord", "link", Some(user), 100), 10),
        )
        .await;

        let rows = exec(&pool, &consume_flow_statement(&state_hash, "discord")).await;
        let row: AuthFlowRow = serde_json::from_value(rows[0].clone()).unwrap();
        assert_eq!(row.mode, "link");
        assert_eq!(row.link_user_id, Some(user));
        assert_eq!(row.next_path, None);
    }

    #[tokio::test]
    async fn login_flow_round_trips_its_next_path() {
        let pool = pool().await;
        let state_hash = sha256("next");
        let mut flow = flow(&state_hash, "discord", "login", None, 100);
        flow.next_path = Some("/device?user_code=BCDF-GHJK");
        exec(&pool, &create_flow_statement(&flow, 10)).await;

        let rows = exec(&pool, &consume_flow_statement(&state_hash, "discord")).await;
        let row: AuthFlowRow = serde_json::from_value(rows[0].clone()).unwrap();
        assert_eq!(
            row.next_path.as_deref(),
            Some("/device?user_code=BCDF-GHJK")
        );
    }

    fn device_flow<'a>(
        device_code_hash: &'a [u8],
        user_code: &'a str,
        client: Option<&'a str>,
        expires_at: i64,
    ) -> NewDeviceFlow<'a> {
        NewDeviceFlow {
            device_code_hash,
            user_code,
            client,
            created_at: 1,
            expires_at,
        }
    }

    #[tokio::test]
    async fn device_flow_approves_and_consumes_single_use() {
        let pool = pool().await;
        let user = new_id();
        seed_user(&pool, &user, "A").await;
        let hash = sha256("device-code");
        assert_eq!(
            exec(
                &pool,
                &create_device_flow_statement(
                    &device_flow(&hash, "BCDF-GHJK", Some("sekai-cli/0.1.0"), 100),
                    10,
                ),
            )
            .await
            .len(),
            0
        );

        let rows = exec(&pool, &device_flow_by_hash_statement(&hash)).await;
        let row: DeviceFlowRow = serde_json::from_value(rows[0].clone()).unwrap();
        assert_eq!(row.user_id, None);

        // A pending flow cannot be consumed.
        assert_eq!(
            exec(&pool, &consume_device_flow_statement(&hash)).await,
            Vec::<Value>::new()
        );

        let approve = approve_device_flow_statement("BCDF-GHJK", &user, 10);
        assert_eq!(exec(&pool, &approve).await.len(), 1);
        // A repeat approval by the same account is idempotent.
        assert_eq!(exec(&pool, &approve).await.len(), 1);
        // Another account cannot steal the approved flow.
        let stranger = new_id();
        seed_user(&pool, &stranger, "B").await;
        assert_eq!(
            exec(
                &pool,
                &approve_device_flow_statement("BCDF-GHJK", &stranger, 10),
            )
            .await,
            Vec::<Value>::new()
        );

        let rows = exec(&pool, &consume_device_flow_statement(&hash)).await;
        let approved: ApprovedDevice = serde_json::from_value(rows[0].clone()).unwrap();
        assert_eq!(approved.user_id, user);
        assert_eq!(approved.client.as_deref(), Some("sekai-cli/0.1.0"));
        // Consumed: a replay finds nothing.
        assert_eq!(
            exec(&pool, &consume_device_flow_statement(&hash)).await,
            Vec::<Value>::new()
        );
        assert_eq!(
            exec(&pool, &device_flow_by_hash_statement(&hash)).await,
            Vec::<Value>::new()
        );
    }

    #[tokio::test]
    async fn device_flow_approval_reports_unknown_and_expired() {
        let pool = pool().await;
        let user = new_id();
        seed_user(&pool, &user, "A").await;

        assert_eq!(
            exec(
                &pool,
                &approve_device_flow_statement("BCDF-GHJK", &user, 10),
            )
            .await,
            Vec::<Value>::new()
        );

        let hash = sha256("expired-device");
        exec(
            &pool,
            &create_device_flow_statement(&device_flow(&hash, "BCDF-GHJK", None, 5), 10),
        )
        .await;
        assert_eq!(
            exec(
                &pool,
                &approve_device_flow_statement("BCDF-GHJK", &user, 10),
            )
            .await,
            Vec::<Value>::new()
        );
        // The expired row stays for the cleanup pass, but never approves.
        let rows = exec(&pool, &device_flow_by_user_code_statement("BCDF-GHJK")).await;
        let row: DeviceFlowRow = serde_json::from_value(rows[0].clone()).unwrap();
        assert!(row.expires_at <= 10);
    }

    #[tokio::test]
    async fn create_device_flow_stops_at_the_pending_cap() {
        let pool = pool().await;
        let first =
            create_device_flow_statement(&device_flow(&sha256("d1"), "BCDF-GHJK", None, 100), 1);
        exec(&pool, &first).await;
        assert_eq!(
            count(&pool, "SELECT COUNT(*) AS n FROM device_flows").await,
            1
        );

        // Table is at the cap: the conditional insert writes nothing.
        let second =
            create_device_flow_statement(&device_flow(&sha256("d2"), "BCDF-GHJM", None, 100), 1);
        exec(&pool, &second).await;
        assert_eq!(
            count(&pool, "SELECT COUNT(*) AS n FROM device_flows").await,
            1
        );
    }

    #[tokio::test]
    async fn create_device_flow_skips_a_colliding_user_code() {
        let pool = pool().await;
        let first = sha256("first");
        exec(
            &pool,
            &create_device_flow_statement(&device_flow(&first, "BCDF-GHJK", None, 100), 10),
        )
        .await;

        // A colliding user code writes nothing and leaves the first flow intact.
        let second = sha256("second");
        exec(
            &pool,
            &create_device_flow_statement(&device_flow(&second, "BCDF-GHJK", None, 100), 10),
        )
        .await;
        assert_eq!(
            count(&pool, "SELECT COUNT(*) AS n FROM device_flows").await,
            1
        );
        assert_eq!(
            exec(&pool, &device_flow_by_hash_statement(&first))
                .await
                .len(),
            1
        );
        assert_eq!(
            exec(&pool, &device_flow_by_hash_statement(&second)).await,
            Vec::<Value>::new()
        );
    }

    #[tokio::test]
    async fn cleanup_reclaims_only_expired_rows() {
        let pool = pool().await;
        let user = new_id();
        seed_user(&pool, &user, "A").await;
        // One expired and one live session.
        for (token, expires_at) in [("old", 5_i64), ("live", 100)] {
            sqlx::query(
                "INSERT INTO sessions (id, token_hash, user_id, created_at, last_seen_at, expires_at, user_agent)
                 VALUES (?, ?, ?, 1, 1, ?, NULL)",
            )
            .bind(new_id().as_bytes().to_vec())
            .bind(sha256(token).to_vec())
            .bind(user.as_bytes().to_vec())
            .bind(expires_at)
            .execute(&pool)
            .await
            .unwrap();
        }
        exec(
            &pool,
            &create_flow_statement(&flow(&sha256("f-old"), "discord", "login", None, 5), 10),
        )
        .await;
        exec(
            &pool,
            &create_flow_statement(&flow(&sha256("f-live"), "discord", "login", None, 100), 10),
        )
        .await;
        exec(
            &pool,
            &create_device_flow_statement(&device_flow(&sha256("d-old"), "BCDF-GHJK", None, 5), 10),
        )
        .await;
        exec(
            &pool,
            &create_device_flow_statement(
                &device_flow(&sha256("d-live"), "BCDF-GHJM", None, 100),
                10,
            ),
        )
        .await;

        exec_batch(&pool, &cleanup_statements(10)).await;
        assert_eq!(count(&pool, "SELECT COUNT(*) AS n FROM sessions").await, 1);
        assert_eq!(
            count(&pool, "SELECT COUNT(*) AS n FROM auth_flows").await,
            1
        );
        assert_eq!(
            count(&pool, "SELECT COUNT(*) AS n FROM device_flows").await,
            1
        );
    }
}
