//! D1 persistence for accounts, identities, and sessions.
//!
//! Account, identity, and session ids are time-ordered UUID v7 values stored
//! as 16-byte BLOBs, matching the repository registry. Tokens never reach a
//! table in plaintext: sessions store the SHA-256 hash of the cookie value.

use serde::Deserialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use worker::{D1Database, D1Type, Result, wasm_bindgen::JsValue};

use super::dto::{Identity, SessionRow, User};

pub const SESSION_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// The sliding expiry only writes when the last touch is this old, so a
/// busy session does not update D1 on every request.
const SESSION_TOUCH_INTERVAL_MS: i64 = 60 * 60 * 1000;

/// Current wall clock as Unix milliseconds.
#[allow(clippy::cast_possible_wrap)]
pub fn now_millis() -> i64 {
    worker::Date::now().as_millis() as i64
}

/// The stored form of a cookie token: never the token itself.
fn token_hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn blob(value: &[u8]) -> JsValue {
    JsValue::from(&D1Type::Blob(value))
}

fn uuid_blob(value: &Uuid) -> JsValue {
    blob(value.as_bytes())
}

#[allow(clippy::cast_precision_loss)]
fn integer(value: i64) -> JsValue {
    JsValue::from_f64(value as f64)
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

/// Look up a session by its raw cookie token, sliding its expiry forward.
pub async fn load(db: &D1Database, token: &str, now: i64) -> Result<Option<LoadedSession>> {
    let row: Option<SessionJoinRow> = db
        .prepare(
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
        )
        .bind(&[blob(&token_hash(token)), integer(now)])?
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
        db.prepare("UPDATE sessions SET last_seen_at = ?, expires_at = ? WHERE id = ?")
            .bind(&[
                integer(last_seen_at),
                integer(expires_at),
                uuid_blob(&row.session_id),
            ])?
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
    db.prepare(
        "SELECT provider, username, display_name, avatar_url, created_at
           FROM identities
          WHERE user_id = ?
          ORDER BY created_at ASC",
    )
    .bind(&[uuid_blob(user_id)])?
    .all()
    .await?
    .results()
}

pub async fn list_sessions(db: &D1Database, user_id: &Uuid, now: i64) -> Result<Vec<SessionRow>> {
    db.prepare(
        "SELECT id, created_at, last_seen_at, expires_at, user_agent
           FROM sessions
          WHERE user_id = ? AND expires_at > ?
          ORDER BY last_seen_at DESC",
    )
    .bind(&[uuid_blob(user_id), integer(now)])?
    .all()
    .await?
    .results()
}

/// Delete one of the user's own sessions; `false` means no such row, so a
/// foreign or already-revoked id reports 404 without leaking which.
pub async fn revoke(db: &D1Database, user_id: &Uuid, session_id: &Uuid) -> Result<bool> {
    let result = db
        .prepare("DELETE FROM sessions WHERE id = ? AND user_id = ?")
        .bind(&[uuid_blob(session_id), uuid_blob(user_id)])?
        .run()
        .await?;
    Ok(result.meta()?.and_then(|meta| meta.changes).unwrap_or(0) > 0)
}

pub async fn delete_by_token(db: &D1Database, token: &str) -> Result<()> {
    db.prepare("DELETE FROM sessions WHERE token_hash = ?")
        .bind(&[blob(&token_hash(token))])?
        .run()
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_tokens_with_sha256() {
        assert_eq!(
            token_hash("abc"),
            *b"\xba\x78\x16\xbf\x8f\x01\xcf\xea\x41\x41\x40\xde\x5d\xae\x22\x23\xb0\x03\x61\xa3\x96\x17\x7a\x9c\xb4\x10\xff\x61\xf2\x00\x15\xad"
        );
    }
}
