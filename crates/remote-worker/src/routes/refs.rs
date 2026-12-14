//! Ref schema tests for `0007_refs.sql` (ADR-0019, ADR-0041, ADR-0050).
//!
//! A hosted repository owns its refs; a fork copies them while the shared
//! history keeps the commits and trees once. These tests exercise the
//! deployed migration against native SQLite (D1's engine) ahead of the
//! write/sync handlers; the read handlers live in `history.rs`.

use sqlx::sqlite::SqlitePool;
use uuid::Uuid;

use crate::routes::test_support;

fn hash(byte: u8) -> Vec<u8> {
    vec![byte; 32]
}

async fn seed_commit(pool: &SqlitePool, history: &Uuid, commit: &[u8], created_at_ms: i64) {
    let root = hash(0xee);
    sqlx::query("INSERT OR IGNORE INTO root_tree (history_id, hash, node) VALUES (?, ?, ?)")
        .bind(history.as_bytes().to_vec())
        .bind(root.clone())
        .bind(vec![0u8])
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO commits (history_id, commit_hash, created_at_ms, root_hash)
         VALUES (?, ?, ?, ?)",
    )
    .bind(history.as_bytes().to_vec())
    .bind(commit.to_vec())
    .bind(created_at_ms)
    .bind(root)
    .execute(pool)
    .await
    .unwrap();
}

async fn seed_ref(pool: &SqlitePool, repository: &Uuid, history: &Uuid, name: &str, commit: &[u8]) {
    sqlx::query(
        "INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
         VALUES (?, ?, ?, ?, 1)",
    )
    .bind(repository.as_bytes().to_vec())
    .bind(history.as_bytes().to_vec())
    .bind(name)
    .bind(commit.to_vec())
    .execute(pool)
    .await
    .unwrap();
}

async fn refs_of(pool: &SqlitePool, repository: &Uuid) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM refs WHERE repository_id = ? ORDER BY name COLLATE BINARY")
        .bind(repository.as_bytes().to_vec())
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn count(pool: &SqlitePool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

/// Seed an organization, a history, and one repository born into it.
async fn seed_network(pool: &SqlitePool, name: &str) -> (Uuid, Uuid, Uuid) {
    let organization = Uuid::now_v7();
    let history = Uuid::now_v7();
    let repository = Uuid::now_v7();
    test_support::seed_organization(pool, &organization, name).await;
    test_support::seed_history(pool, &history).await;
    test_support::seed_repository(pool, &organization, &repository, &history, name).await;
    (organization, history, repository)
}

#[tokio::test]
async fn a_fork_copies_refs_and_keeps_the_shared_history() {
    let pool = test_support::pool().await;
    let organization = Uuid::now_v7();
    let history = Uuid::now_v7();
    let source = Uuid::now_v7();
    let fork = Uuid::now_v7();
    test_support::seed_organization(&pool, &organization, "org").await;
    test_support::seed_history(&pool, &history).await;
    test_support::seed_repository(&pool, &organization, &source, &history, "source").await;
    test_support::seed_repository(&pool, &organization, &fork, &history, "fork").await;

    seed_commit(&pool, &history, &hash(0xaa), 1).await;
    seed_ref(&pool, &source, &history, "refs/heads/main", &hash(0xaa)).await;

    // A fork copies its source's refs; the commit row stays shared.
    sqlx::query(
        "INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
         SELECT ?, history_id, name, commit_hash, created_at_ms
         FROM refs WHERE repository_id = ?",
    )
    .bind(fork.as_bytes().to_vec())
    .bind(source.as_bytes().to_vec())
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(refs_of(&pool, &source).await, ["refs/heads/main"]);
    assert_eq!(refs_of(&pool, &fork).await, ["refs/heads/main"]);
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM commits").await, 1);

    // Deleting the source reclaims its refs but leaves the fork and history.
    sqlx::query("DELETE FROM repositories WHERE id = ?")
        .bind(source.as_bytes().to_vec())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(refs_of(&pool, &source).await, Vec::<String>::new());
    assert_eq!(refs_of(&pool, &fork).await, ["refs/heads/main"]);
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM commits").await, 1);
}

#[tokio::test]
async fn refs_belong_to_an_existing_repository() {
    let pool = test_support::pool().await;
    let (_, history, repository) = seed_network(&pool, "org").await;
    let (_, other_history, other) = seed_network(&pool, "other").await;
    seed_commit(&pool, &history, &hash(0xaa), 1).await;
    seed_commit(&pool, &other_history, &hash(0xbb), 2).await;

    let missing = sqlx::query(
        "INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
         VALUES (?, ?, 'refs/heads/main', ?, 1)",
    )
    .bind(Uuid::now_v7().as_bytes().to_vec())
    .bind(history.as_bytes().to_vec())
    .bind(hash(0xaa))
    .execute(&pool)
    .await;
    assert!(missing.is_err(), "a ref must belong to a repository");

    // The primary key scopes the name to its repository, so two repositories
    // may use the same refname independently.
    seed_ref(&pool, &repository, &history, "refs/heads/main", &hash(0xaa)).await;
    seed_ref(
        &pool,
        &other,
        &other_history,
        "refs/heads/main",
        &hash(0xbb),
    )
    .await;
    assert_eq!(refs_of(&pool, &repository).await, ["refs/heads/main"]);
    assert_eq!(refs_of(&pool, &other).await, ["refs/heads/main"]);
}

#[tokio::test]
async fn a_ref_history_must_match_its_repository() {
    let pool = test_support::pool().await;
    let (_, history, repository) = seed_network(&pool, "org").await;
    let (_, other_history, _) = seed_network(&pool, "other").await;
    seed_commit(&pool, &history, &hash(0xaa), 1).await;
    seed_commit(&pool, &other_history, &hash(0xbb), 2).await;

    let cross = sqlx::query(
        "INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
         VALUES (?, ?, 'refs/heads/main', ?, 1)",
    )
    .bind(repository.as_bytes().to_vec())
    .bind(other_history.as_bytes().to_vec())
    .bind(hash(0xbb))
    .execute(&pool)
    .await;
    assert!(
        cross.is_err(),
        "a ref must live in its repository's history"
    );
}

#[tokio::test]
async fn a_ref_must_point_to_a_commit_in_its_history() {
    let pool = test_support::pool().await;
    let (_, history, repository) = seed_network(&pool, "org").await;
    let (_, other_history, _) = seed_network(&pool, "other").await;
    seed_commit(&pool, &history, &hash(0xaa), 1).await;
    seed_commit(&pool, &other_history, &hash(0xbb), 2).await;

    // A ref cannot name a commit that was never stored.
    let missing = sqlx::query(
        "INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
         VALUES (?, ?, 'refs/heads/main', ?, 1)",
    )
    .bind(repository.as_bytes().to_vec())
    .bind(history.as_bytes().to_vec())
    .bind(hash(0xcc))
    .execute(&pool)
    .await;
    assert!(missing.is_err(), "a ref must name a stored commit");

    // Nor a commit from another fork network.
    let cross = sqlx::query(
        "INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
         VALUES (?, ?, 'refs/heads/main', ?, 1)",
    )
    .bind(repository.as_bytes().to_vec())
    .bind(history.as_bytes().to_vec())
    .bind(hash(0xbb))
    .execute(&pool)
    .await;
    assert!(cross.is_err(), "a ref commit must live in its history");
}

#[tokio::test]
async fn refs_are_ordered_by_full_refname_and_limited_to_heads_and_tags() {
    let pool = test_support::pool().await;
    let (_, history, repository) = seed_network(&pool, "org").await;
    seed_commit(&pool, &history, &hash(0xaa), 1).await;
    for name in ["refs/tags/v1", "refs/heads/main", "refs/heads/feature/a"] {
        seed_ref(&pool, &repository, &history, name, &hash(0xaa)).await;
    }
    assert_eq!(
        refs_of(&pool, &repository).await,
        ["refs/heads/feature/a", "refs/heads/main", "refs/tags/v1"]
    );

    let duplicate = sqlx::query(
        "INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
         VALUES (?, ?, 'refs/heads/main', ?, 1)",
    )
    .bind(repository.as_bytes().to_vec())
    .bind(history.as_bytes().to_vec())
    .bind(hash(0xaa))
    .execute(&pool)
    .await;
    assert!(duplicate.is_err(), "a ref name is unique per repository");

    // Remote-tracking refs stay client-side, and an empty short name is not
    // a ref.
    for name in ["refs/remotes/origin/main", "refs/heads/"] {
        let invalid = sqlx::query(
            "INSERT INTO refs (repository_id, history_id, name, commit_hash, created_at_ms)
             VALUES (?, ?, ?, ?, 1)",
        )
        .bind(repository.as_bytes().to_vec())
        .bind(history.as_bytes().to_vec())
        .bind(name)
        .bind(hash(0xaa))
        .execute(&pool)
        .await;
        assert!(invalid.is_err(), "{name} must not be a hosted ref");
    }
}
