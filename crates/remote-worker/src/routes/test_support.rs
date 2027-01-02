//! Shared native-SQLite setup for the route SQL tests.
//!
//! D1 is SQLite, so applying the deployed migrations verbatim exercises the
//! real tables, constraints, and indexes without the Workers runtime.

use sqlx::sqlite::{SqlitePool, SqlitePoolOptions};
use uuid::Uuid;

const MIGRATIONS: &[(&str, &str)] = &[
    (
        "0001_repositories.sql",
        include_str!("../../migrations/0001_repositories.sql"),
    ),
    (
        "0002_auth.sql",
        include_str!("../../migrations/0002_auth.sql"),
    ),
    (
        "0003_organization_members.sql",
        include_str!("../../migrations/0003_organization_members.sql"),
    ),
    (
        "0004_device_auth.sql",
        include_str!("../../migrations/0004_device_auth.sql"),
    ),
    (
        "0005_repository_stars.sql",
        include_str!("../../migrations/0005_repository_stars.sql"),
    ),
    (
        "0006_commits.sql",
        include_str!("../../migrations/0006_commits.sql"),
    ),
    (
        "0007_refs.sql",
        include_str!("../../migrations/0007_refs.sql"),
    ),
    (
        "0008_user_follows.sql",
        include_str!("../../migrations/0008_user_follows.sql"),
    ),
    (
        "0009_entity_metadata.sql",
        include_str!("../../migrations/0009_entity_metadata.sql"),
    ),
    (
        "0010_organization_avatars.sql",
        include_str!("../../migrations/0010_organization_avatars.sql"),
    ),
    (
        "0011_organization_follows.sql",
        include_str!("../../migrations/0011_organization_follows.sql"),
    ),
    (
        "0012_objects.sql",
        include_str!("../../migrations/0012_objects.sql"),
    ),
    (
        "0013_dimension_sizes.sql",
        include_str!("../../migrations/0013_dimension_sizes.sql"),
    ),
    (
        "0014_user_roles.sql",
        include_str!("../../migrations/0014_user_roles.sql"),
    ),
];

const ENTITY_METADATA_MIGRATION: &str = "0009_entity_metadata.sql";

async fn apply_migrations(pool: &SqlitePool, migrations: &[(&str, &'static str)]) {
    for &(_, migration) in migrations {
        sqlx::raw_sql(migration).execute(pool).await.unwrap();
    }
}

pub(crate) async fn empty_pool() -> SqlitePool {
    // One connection keeps the whole test on a single in-memory database.
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    // D1 enforces foreign keys; enable the same behavior here.
    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&pool)
        .await
        .unwrap();
    pool
}

pub(crate) async fn pool() -> SqlitePool {
    let pool = empty_pool().await;
    apply_migrations(&pool, MIGRATIONS).await;
    pool
}

/// A database at the last pre-metadata schema, for testing the `0009`
/// backfill over existing entities and relations.
pub(crate) async fn pool_before_entity_metadata() -> SqlitePool {
    let pool = empty_pool().await;
    let boundary = MIGRATIONS
        .iter()
        .position(|(name, _)| *name == ENTITY_METADATA_MIGRATION)
        .expect("the entity metadata migration must be listed");
    apply_migrations(&pool, &MIGRATIONS[..boundary]).await;
    pool
}

pub(crate) async fn seed_user(pool: &SqlitePool, id: &Uuid, name: &str) {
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

pub(crate) async fn seed_organization(pool: &SqlitePool, id: &Uuid, name: &str) {
    sqlx::query("INSERT INTO organizations (id, name) VALUES (?, ?)")
        .bind(id.as_bytes().to_vec())
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
}

pub(crate) async fn seed_identity(
    pool: &SqlitePool,
    user_id: &Uuid,
    provider: &str,
    username: &str,
) {
    sqlx::query(
        "INSERT INTO identities
         (id, user_id, provider, provider_user_id, username, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 1, 1)",
    )
    .bind(Uuid::now_v7().as_bytes().to_vec())
    .bind(user_id.as_bytes().to_vec())
    .bind(provider)
    .bind(format!("{provider}-{username}"))
    .bind(username)
    .execute(pool)
    .await
    .unwrap();
}

pub(crate) async fn seed_history(pool: &SqlitePool, id: &Uuid) {
    sqlx::query("INSERT INTO histories (id) VALUES (?)")
        .bind(id.as_bytes().to_vec())
        .execute(pool)
        .await
        .unwrap();
}

pub(crate) async fn seed_repository(
    pool: &SqlitePool,
    organization_id: &Uuid,
    repository_id: &Uuid,
    history_id: &Uuid,
    name: &str,
) {
    sqlx::query(
        "INSERT INTO repositories (id, organization, history_id, name, description)
         VALUES (?, ?, ?, ?, NULL)",
    )
    .bind(repository_id.as_bytes().to_vec())
    .bind(organization_id.as_bytes().to_vec())
    .bind(history_id.as_bytes().to_vec())
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
}
