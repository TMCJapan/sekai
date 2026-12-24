//! Admin-only endpoints under `/v1/admin`.
//!
//! Authorization is server-side: the caller must be signed in and hold the
//! `admin` role in `user_roles`. The admin page uses this surface to list
//! accounts and their role assignments; a non-admin caller receives 403.

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::{D1Database, Request, Response, Result, RouteContext, console_error, console_log};

use super::DB_BINDING;
use super::auth;
use super::serialize_iso;
use super::viewer_json;
use crate::error::ApiError;
use crate::origin::AllowedOrigin;

const ADMIN_ROLE: &str = "admin";

/// Every account in display-name order with its roles. The left join keeps
/// accounts without roles in the listing; the `role` ordering makes each
/// account's rows contiguous and the role list deterministic.
const SELECT_ADMIN_USERS: &str = "\
SELECT u.id AS user_id, u.display_name, u.avatar_url, u.created_at, r.role
FROM users u
LEFT JOIN user_roles r ON r.user_id = u.id
ORDER BY u.display_name, u.id, r.role";

#[derive(Deserialize)]
struct AdminUserRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    user_id: Uuid,
    display_name: String,
    avatar_url: Option<String>,
    created_at: i64,
    role: Option<String>,
}

/// One account on the admin page.
#[derive(Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct AdminUser {
    id: Uuid,
    display_name: String,
    avatar_url: Option<String>,
    #[serde(serialize_with = "serialize_iso")]
    created_at: i64,
    roles: Vec<String>,
}

/// `GET /v1/admin/users`: every account and its roles. Requires the `admin`
/// role; anonymous callers receive 401 and other signed-in accounts 403.
pub async fn list_users(request: Request, ctx: RouteContext<AllowedOrigin>) -> Result<Response> {
    let db = match ctx.d1(DB_BINDING) {
        Ok(db) => db,
        Err(err) => return storage_error(err).respond(500),
    };
    let Some(user_id) = auth::current_user_id(&request, &ctx.env, &db).await? else {
        return unauthorized().respond(401);
    };
    match auth::has_role(&db, &user_id, ADMIN_ROLE).await {
        Ok(true) => {}
        Ok(false) => return forbidden().respond(403),
        Err(err) => return storage_error(err).respond(500),
    }
    console_log!("GET /v1/admin/users: admin={user_id}");
    match list_admin_users(&db).await {
        Ok(users) => viewer_json(&users),
        Err(err) => err.respond(500),
    }
}

async fn list_admin_users(db: &D1Database) -> std::result::Result<Vec<AdminUser>, ApiError> {
    let rows = db
        .prepare(SELECT_ADMIN_USERS)
        .all()
        .await
        .map_err(storage_error)?
        .results::<AdminUserRow>()
        .map_err(storage_error)?;
    Ok(group_admin_users(rows))
}

fn group_admin_users(rows: Vec<AdminUserRow>) -> Vec<AdminUser> {
    let mut users: Vec<AdminUser> = Vec::new();
    for row in rows {
        match users.last_mut() {
            Some(user) if user.id == row.user_id => {
                if let Some(role) = row.role {
                    user.roles.push(role);
                }
            }
            _ => users.push(AdminUser {
                id: row.user_id,
                display_name: row.display_name,
                avatar_url: row.avatar_url,
                created_at: row.created_at,
                roles: row.role.into_iter().collect(),
            }),
        }
    }
    users
}

fn unauthorized() -> ApiError {
    ApiError {
        code: "unauthorized",
        message: "sign-in is required".to_owned(),
    }
}

fn forbidden() -> ApiError {
    ApiError {
        code: "forbidden",
        message: "admin role is required".to_owned(),
    }
}

fn storage_error(err: impl std::fmt::Display) -> ApiError {
    console_error!("admin storage failed: {err}");
    ApiError {
        code: "storage_error",
        message: "admin storage failed".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::test_support;
    use sqlx::Row;
    use sqlx::sqlite::SqlitePool;

    #[test]
    fn serializes_an_admin_user() {
        let user = AdminUser {
            id: Uuid::from_u128(1),
            display_name: "topi".to_owned(),
            avatar_url: None,
            created_at: 0,
            roles: vec!["admin".to_owned()],
        };
        assert_eq!(
            serde_json::to_string(&user).unwrap(),
            r#"{"id":"00000000-0000-0000-0000-000000000001","displayName":"topi","avatarUrl":null,"createdAt":"1970-01-01T00:00:00Z","roles":["admin"]}"#
        );
    }

    #[test]
    fn groups_roles_under_their_account() {
        let alice = Uuid::from_u128(1);
        let bob = Uuid::from_u128(2);
        let rows = vec![
            AdminUserRow {
                user_id: alice,
                display_name: "alice".to_owned(),
                avatar_url: None,
                created_at: 1,
                role: Some("admin".to_owned()),
            },
            AdminUserRow {
                user_id: alice,
                display_name: "alice".to_owned(),
                avatar_url: None,
                created_at: 1,
                role: Some("editor".to_owned()),
            },
            AdminUserRow {
                user_id: bob,
                display_name: "bob".to_owned(),
                avatar_url: None,
                created_at: 2,
                role: None,
            },
        ];
        let users = group_admin_users(rows);
        assert_eq!(users.len(), 2);
        assert_eq!(users[0].id, alice);
        assert_eq!(users[0].roles, ["admin", "editor"]);
        assert_eq!(users[1].id, bob);
        assert_eq!(users[1].roles, Vec::<String>::new());
    }

    async fn seed_role(pool: &SqlitePool, user: &Uuid, role: &str, granted_by: Option<&Uuid>) {
        sqlx::query(
            "INSERT INTO user_roles (user_id, role, granted_by, granted_at, reason)
             VALUES (?, ?, ?, 10, 'test grant')",
        )
        .bind(user.as_bytes().to_vec())
        .bind(role)
        .bind(granted_by.map(|id| id.as_bytes().to_vec()))
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn reads_accounts_with_their_roles() {
        let pool = test_support::pool().await;
        let alice = Uuid::now_v7();
        let bob = Uuid::now_v7();
        let carol = Uuid::now_v7();
        test_support::seed_user(&pool, &alice, "alice").await;
        test_support::seed_user(&pool, &bob, "bob").await;
        test_support::seed_user(&pool, &carol, "carol").await;
        seed_role(&pool, &alice, "editor", Some(&bob)).await;
        seed_role(&pool, &alice, "admin", Some(&bob)).await;
        seed_role(&pool, &bob, "admin", Some(&alice)).await;

        let rows = sqlx::query(SELECT_ADMIN_USERS)
            .fetch_all(&pool)
            .await
            .unwrap();
        let mut grouped: Vec<(String, Option<String>)> = rows
            .iter()
            .map(|row| {
                (
                    row.try_get::<String, _>("display_name").unwrap(),
                    row.try_get::<Option<String>, _>("role").unwrap(),
                )
            })
            .collect();
        grouped.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.cmp(&right.1)));
        assert_eq!(
            grouped,
            [
                ("alice".to_owned(), Some("admin".to_owned())),
                ("alice".to_owned(), Some("editor".to_owned())),
                ("bob".to_owned(), Some("admin".to_owned())),
                ("carol".to_owned(), None),
            ]
        );
    }

    #[tokio::test]
    async fn roles_cascade_with_the_account_and_are_unique_per_user() {
        let pool = test_support::pool().await;
        let granter = Uuid::now_v7();
        let grantee = Uuid::now_v7();
        test_support::seed_user(&pool, &granter, "granter").await;
        test_support::seed_user(&pool, &grantee, "grantee").await;
        seed_role(&pool, &grantee, "admin", Some(&granter)).await;

        let duplicate = sqlx::query(
            "INSERT INTO user_roles (user_id, role, granted_by, granted_at)
             VALUES (?, 'admin', ?, 20)",
        )
        .bind(grantee.as_bytes().to_vec())
        .bind(granter.as_bytes().to_vec())
        .execute(&pool)
        .await;
        assert!(duplicate.is_err(), "(user_id, role) is the primary key");

        sqlx::query("DELETE FROM users WHERE id = ?")
            .bind(grantee.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_roles")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(remaining, 0);
    }
}
