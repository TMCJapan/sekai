//! Admin-only endpoints under `/v1/admin`.
//!
//! Authorization is server-side: the caller must be signed in and hold the
//! `admin` role in `user_roles`. The admin page uses this surface to list
//! accounts and their role assignments; a non-admin caller receives 403.

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use worker::{
    D1Database, D1Type, Request, Response, Result, RouteContext, console_error, console_log,
};

use super::DB_BINDING;
use super::auth;
use super::serialize_iso;
use super::viewer_json;
use crate::error::ApiError;
use crate::origin::AllowedOrigin;

const ADMIN_ROLE: &str = "admin";
/// Default and maximum page size for the account listing. The cap bounds one
/// response below D1's row and Worker memory limits as the account table
/// grows.
const DEFAULT_ADMIN_USER_LIMIT: i32 = 50;
const MAX_ADMIN_USER_LIMIT: i32 = 200;

/// One bounded page of accounts in display-name order with their roles. The
/// inner query pages accounts before the join, so `LIMIT`/`OFFSET` never split
/// an account's roles; the left join keeps accounts without roles in the
/// listing, and the `role` ordering makes the role list deterministic.
const SELECT_ADMIN_USERS: &str = "\
SELECT u.id AS user_id, u.display_name, u.avatar_url, u.created_at, r.role
FROM (
  SELECT id, display_name, avatar_url, created_at
  FROM users
  ORDER BY display_name, id
  LIMIT ?1 OFFSET ?2
) u
LEFT JOIN user_roles r ON r.user_id = u.id
ORDER BY u.display_name, u.id, r.role";

const COUNT_ADMIN_USERS: &str = "SELECT COUNT(*) AS total FROM users";

#[derive(Deserialize)]
struct AdminUserRow {
    #[serde(deserialize_with = "uuid::serde::bytes::deserialize")]
    user_id: Uuid,
    display_name: String,
    avatar_url: Option<String>,
    created_at: i64,
    role: Option<String>,
}

#[derive(Deserialize)]
struct AdminUsersTotalRow {
    total: i64,
}

#[derive(Debug, PartialEq, Eq)]
struct AdminUsersQuery {
    limit: i32,
    offset: i32,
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

/// One bounded page of accounts plus the total account count on the first
/// page. Later pages omit `total` so they skip the whole-table count; the
/// caller already knows it from its first request.
#[derive(Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct AdminUsersResponse {
    users: Vec<AdminUser>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total: Option<i64>,
    limit: i32,
    offset: i32,
}

/// `GET /v1/admin/users?limit=<n>&offset=<n>`: one page of accounts and its
/// roles. Requires the `admin` role; anonymous callers receive 401 and other
/// signed-in accounts 403. `limit` defaults to [`DEFAULT_ADMIN_USER_LIMIT`]
/// and may not exceed [`MAX_ADMIN_USER_LIMIT`].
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
    let url = request.url()?;
    let query = match parse_admin_users_query(
        url.query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned())),
    ) {
        Ok(query) => query,
        Err(err) => return err.respond(422),
    };
    console_log!(
        "GET /v1/admin/users: admin={user_id} limit={} offset={}",
        query.limit,
        query.offset
    );
    match list_admin_users(&db, query).await {
        Ok(page) => viewer_json(&page),
        Err(err) => err.respond(500),
    }
}

fn parse_admin_users_query(
    pairs: impl IntoIterator<Item = (String, String)>,
) -> std::result::Result<AdminUsersQuery, ApiError> {
    let mut query = AdminUsersQuery {
        limit: DEFAULT_ADMIN_USER_LIMIT,
        offset: 0,
    };
    for (key, value) in pairs {
        match key.as_str() {
            "limit" => match value.parse::<i32>() {
                Ok(parsed) if (1..=MAX_ADMIN_USER_LIMIT).contains(&parsed) => query.limit = parsed,
                _ => {
                    return Err(ApiError {
                        code: "invalid_limit",
                        message: format!("limit must be between 1 and {MAX_ADMIN_USER_LIMIT}"),
                    });
                }
            },
            "offset" => match value.parse::<i32>() {
                Ok(parsed) if parsed >= 0 => query.offset = parsed,
                _ => {
                    return Err(ApiError {
                        code: "invalid_offset",
                        message: "offset must be a non-negative integer".to_owned(),
                    });
                }
            },
            _ => {}
        }
    }
    Ok(query)
}

async fn list_admin_users(
    db: &D1Database,
    query: AdminUsersQuery,
) -> std::result::Result<AdminUsersResponse, ApiError> {
    let rows = db
        .prepare(SELECT_ADMIN_USERS)
        .bind_refs(&[D1Type::Integer(query.limit), D1Type::Integer(query.offset)])
        .map_err(storage_error)?
        .all()
        .await
        .map_err(storage_error)?
        .results::<AdminUserRow>()
        .map_err(storage_error)?;
    let total = if query.offset == 0 {
        Some(
            db.prepare(COUNT_ADMIN_USERS)
                .first::<AdminUsersTotalRow>(None)
                .await
                .map_err(storage_error)?
                .map_or(0, |row| row.total),
        )
    } else {
        None
    };
    Ok(AdminUsersResponse {
        users: group_admin_users(rows),
        total,
        limit: query.limit,
        offset: query.offset,
    })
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
    fn serializes_total_only_on_the_first_page() {
        let first = AdminUsersResponse {
            users: Vec::new(),
            total: Some(3),
            limit: 50,
            offset: 0,
        };
        assert_eq!(
            serde_json::to_string(&first).unwrap(),
            r#"{"users":[],"total":3,"limit":50,"offset":0}"#
        );

        let next = AdminUsersResponse {
            users: Vec::new(),
            total: None,
            limit: 50,
            offset: 50,
        };
        assert_eq!(
            serde_json::to_string(&next).unwrap(),
            r#"{"users":[],"limit":50,"offset":50}"#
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
    async fn reads_accounts_with_their_roles_in_query_order() {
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
            .bind(10_i32)
            .bind(0_i32)
            .fetch_all(&pool)
            .await
            .unwrap();
        let grouped: Vec<(String, Option<String>)> = rows
            .iter()
            .map(|row| {
                (
                    row.try_get::<String, _>("display_name").unwrap(),
                    row.try_get::<Option<String>, _>("role").unwrap(),
                )
            })
            .collect();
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
    async fn pages_accounts_without_splitting_their_roles() {
        let pool = test_support::pool().await;
        let alice = Uuid::now_v7();
        let bob = Uuid::now_v7();
        let carol = Uuid::now_v7();
        test_support::seed_user(&pool, &alice, "alice").await;
        test_support::seed_user(&pool, &bob, "bob").await;
        test_support::seed_user(&pool, &carol, "carol").await;
        seed_role(&pool, &alice, "editor", None).await;
        seed_role(&pool, &alice, "admin", None).await;
        seed_role(&pool, &bob, "admin", None).await;

        let expected = [
            vec![
                ("alice".to_owned(), Some("admin".to_owned())),
                ("alice".to_owned(), Some("editor".to_owned())),
            ],
            vec![("bob".to_owned(), Some("admin".to_owned()))],
            vec![("carol".to_owned(), None)],
            Vec::new(),
        ];
        for (offset, expected) in expected.into_iter().enumerate() {
            let rows = sqlx::query(SELECT_ADMIN_USERS)
                .bind(1_i32)
                .bind(i32::try_from(offset).unwrap())
                .fetch_all(&pool)
                .await
                .unwrap();
            let page: Vec<(String, Option<String>)> = rows
                .iter()
                .map(|row| {
                    (
                        row.try_get::<String, _>("display_name").unwrap(),
                        row.try_get::<Option<String>, _>("role").unwrap(),
                    )
                })
                .collect();
            assert_eq!(page, expected, "offset {offset}");
        }

        let total: i64 = sqlx::query_scalar(COUNT_ADMIN_USERS)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(total, 3);
    }

    #[test]
    fn parses_admin_user_paging_bounds() {
        let query_pairs = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        };

        let default = parse_admin_users_query(query_pairs(&[])).unwrap();
        assert_eq!(
            default,
            AdminUsersQuery {
                limit: DEFAULT_ADMIN_USER_LIMIT,
                offset: 0,
            }
        );

        let query =
            parse_admin_users_query(query_pairs(&[("limit", "25"), ("offset", "50")])).unwrap();
        assert_eq!(
            query,
            AdminUsersQuery {
                limit: 25,
                offset: 50
            }
        );

        for bad in ["0", "201", "-1", "many", ""] {
            let err = parse_admin_users_query(query_pairs(&[("limit", bad)])).unwrap_err();
            assert_eq!(err.code, "invalid_limit", "limit {bad:?}");
            assert!(err.message.contains("between 1 and 200"));
        }
        for bad in ["-1", "many", ""] {
            let err = parse_admin_users_query(query_pairs(&[("offset", bad)])).unwrap_err();
            assert_eq!(err.code, "invalid_offset", "offset {bad:?}");
        }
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

    #[tokio::test]
    async fn deleting_a_granter_clears_granted_by_and_keeps_the_role() {
        let pool = test_support::pool().await;
        let granter = Uuid::now_v7();
        let grantee = Uuid::now_v7();
        test_support::seed_user(&pool, &granter, "granter").await;
        test_support::seed_user(&pool, &grantee, "grantee").await;
        seed_role(&pool, &grantee, "editor", Some(&granter)).await;

        sqlx::query("DELETE FROM users WHERE id = ?")
            .bind(granter.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();

        let granted_by: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT granted_by FROM user_roles WHERE user_id = ? AND role = 'editor'",
        )
        .bind(grantee.as_bytes().to_vec())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(granted_by, None);
    }
}
