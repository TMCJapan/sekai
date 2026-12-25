//! Commit-graph schema tests for `0006_commits.sql` (ADR-0050).
//!
//! The hosted commit graph lives in a `histories` namespace shared by every
//! repository of a fork network: a fork copies refs, not commit rows, while
//! unrelated networks stay isolated so a cross-repository hash collision can
//! never conflate them. These tests exercise the deployed migrations against
//! native SQLite (D1's engine) ahead of the write/sync handlers (ADR-0041);
//! the read handlers live in `history.rs`.

use sqlx::Row;
use sqlx::sqlite::SqlitePool;
use uuid::Uuid;

use crate::routes::test_support;

/// A 32-byte commit hash filled with one byte, for readable fixtures.
fn hash(byte: u8) -> Vec<u8> {
    vec![byte; 32]
}

async fn seed_root_tree(pool: &SqlitePool, history: &Uuid, root: &[u8]) {
    sqlx::query("INSERT OR IGNORE INTO root_tree (history_id, hash, node) VALUES (?, ?, ?)")
        .bind(history.as_bytes().to_vec())
        .bind(root.to_vec())
        .bind(vec![0u8])
        .execute(pool)
        .await
        .unwrap();
}

async fn seed_commit(pool: &SqlitePool, history: &Uuid, commit: &[u8], created_at_ms: i64) {
    let root = hash(0xee);
    seed_root_tree(pool, history, &root).await;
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

async fn seed_parent(pool: &SqlitePool, history: &Uuid, child: &[u8], parent: &[u8]) {
    sqlx::query(
        "INSERT INTO commit_parents (history_id, commit_hash, parent_hash) VALUES (?, ?, ?)",
    )
    .bind(history.as_bytes().to_vec())
    .bind(child.to_vec())
    .bind(parent.to_vec())
    .execute(pool)
    .await
    .unwrap();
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
async fn a_fork_shares_one_set_of_commit_rows() {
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
    seed_commit(&pool, &history, &hash(0xbb), 2).await;
    seed_parent(&pool, &history, &hash(0xbb), &hash(0xaa)).await;

    // Both repositories resolve the same history, so the graph is stored once.
    let shared: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM repositories WHERE id IN (?, ?) AND history_id = ?",
    )
    .bind(source.as_bytes().to_vec())
    .bind(fork.as_bytes().to_vec())
    .bind(history.as_bytes().to_vec())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(shared, 2);
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM commits").await, 2);
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM commit_parents").await, 1);
}

#[tokio::test]
async fn a_commit_must_name_a_root_tree_in_its_history() {
    let pool = test_support::pool().await;
    let (_, history, _) = seed_network(&pool, "org").await;
    let (_, other_history, _) = seed_network(&pool, "other").await;
    let root = hash(0xdd);
    seed_root_tree(&pool, &other_history, &root).await;

    let missing = sqlx::query(
        "INSERT INTO commits (history_id, commit_hash, created_at_ms, root_hash)
         VALUES (?, ?, 1, ?)",
    )
    .bind(history.as_bytes().to_vec())
    .bind(hash(0xaa))
    .bind(hash(0xbb))
    .execute(&pool)
    .await;
    assert!(missing.is_err(), "a commit must name an existing root tree");

    let cross = sqlx::query(
        "INSERT INTO commits (history_id, commit_hash, created_at_ms, root_hash)
         VALUES (?, ?, 1, ?)",
    )
    .bind(history.as_bytes().to_vec())
    .bind(hash(0xaa))
    .bind(&root)
    .execute(&pool)
    .await;
    assert!(
        cross.is_err(),
        "a commit's root tree must live in the same history"
    );
}

#[tokio::test]
async fn unrelated_histories_isolate_identical_hashes() {
    let pool = test_support::pool().await;
    let (_, first, _) = seed_network(&pool, "first").await;
    let (_, second, _) = seed_network(&pool, "second").await;

    // The same commit hash in two networks is two distinct rows.
    seed_commit(&pool, &first, &hash(0xaa), 1).await;
    seed_commit(&pool, &second, &hash(0xaa), 1).await;
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM commits").await, 2);

    // An edge cannot name a commit that lives in another history.
    seed_commit(&pool, &first, &hash(0xbb), 2).await;
    seed_commit(&pool, &second, &hash(0xcc), 3).await;
    let cross = sqlx::query(
        "INSERT INTO commit_parents (history_id, commit_hash, parent_hash) VALUES (?, ?, ?)",
    )
    .bind(first.as_bytes().to_vec())
    .bind(hash(0xbb))
    .bind(hash(0xcc))
    .execute(&pool)
    .await;
    assert!(cross.is_err(), "a parent must live in the same history");
}

#[tokio::test]
async fn duplicate_parents_collapse_and_read_in_canonical_order() {
    let pool = test_support::pool().await;
    let (_, history, _) = seed_network(&pool, "org").await;
    seed_commit(&pool, &history, &hash(0xaa), 1).await;
    seed_commit(&pool, &history, &hash(0xbb), 2).await;
    seed_commit(&pool, &history, &hash(0xcc), 3).await;

    // A merge lists two parents; repeating one is absorbed by the primary key.
    seed_parent(&pool, &history, &hash(0xcc), &hash(0xbb)).await;
    seed_parent(&pool, &history, &hash(0xcc), &hash(0xaa)).await;
    let again = sqlx::query(
        "INSERT OR IGNORE INTO commit_parents (history_id, commit_hash, parent_hash)
         VALUES (?, ?, ?)",
    )
    .bind(history.as_bytes().to_vec())
    .bind(hash(0xcc))
    .bind(hash(0xaa))
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(again.rows_affected(), 0);

    let parents: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT parent_hash FROM commit_parents
         WHERE history_id = ? AND commit_hash = ? ORDER BY parent_hash",
    )
    .bind(history.as_bytes().to_vec())
    .bind(hash(0xcc))
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(parents, vec![hash(0xaa), hash(0xbb)]);
}

#[tokio::test]
async fn deleting_a_repository_keeps_the_shared_history() {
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

    sqlx::query("DELETE FROM repositories WHERE id = ?")
        .bind(source.as_bytes().to_vec())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM commits").await, 1);
    let fork_history: Vec<u8> =
        sqlx::query_scalar("SELECT history_id FROM repositories WHERE id = ?")
            .bind(fork.as_bytes().to_vec())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(fork_history, history.as_bytes().to_vec());
}

#[tokio::test]
async fn a_history_survives_until_its_last_repository_leaves() {
    let pool = test_support::pool().await;
    let (_, history, repository) = seed_network(&pool, "org").await;
    seed_commit(&pool, &history, &hash(0xaa), 1).await;
    seed_commit(&pool, &history, &hash(0xbb), 2).await;
    seed_parent(&pool, &history, &hash(0xbb), &hash(0xaa)).await;

    // A repository still references the history, so deleting it fails loudly.
    let blocked = sqlx::query("DELETE FROM histories WHERE id = ?")
        .bind(history.as_bytes().to_vec())
        .execute(&pool)
        .await;
    assert!(blocked.is_err(), "a referenced history must not be deleted");

    sqlx::query("DELETE FROM repositories WHERE id = ?")
        .bind(repository.as_bytes().to_vec())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM histories WHERE id = ?")
        .bind(history.as_bytes().to_vec())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM commits").await, 0);
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM commit_parents").await, 0);
}

#[tokio::test]
async fn parent_deletes_fail_loudly_and_child_deletes_reclaim_edges() {
    let pool = test_support::pool().await;
    let (_, history, _) = seed_network(&pool, "org").await;
    seed_commit(&pool, &history, &hash(0xaa), 1).await;
    seed_commit(&pool, &history, &hash(0xbb), 2).await;
    seed_parent(&pool, &history, &hash(0xbb), &hash(0xaa)).await;

    // Deleting a parent that children still point at is refused.
    let parent = sqlx::query("DELETE FROM commits WHERE history_id = ? AND commit_hash = ?")
        .bind(history.as_bytes().to_vec())
        .bind(hash(0xaa))
        .execute(&pool)
        .await;
    assert!(
        parent.is_err(),
        "a parent with children must not be deleted"
    );

    // Deleting the child reclaims its outgoing edge and leaves the parent.
    sqlx::query("DELETE FROM commits WHERE history_id = ? AND commit_hash = ?")
        .bind(history.as_bytes().to_vec())
        .bind(hash(0xbb))
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM commit_parents").await, 0);
    assert_eq!(count(&pool, "SELECT COUNT(*) FROM commits").await, 1);
}

/// Parent-side deletes and reverse edges must not scan the history's edges.
/// SQLite never indexes the child side of a foreign key on its own, so the
/// parent index is the only thing keeping those lookups sargable.
#[tokio::test]
async fn reverse_parent_lookups_use_the_parent_index() {
    let pool = test_support::pool().await;
    let rows = sqlx::query(
        "EXPLAIN QUERY PLAN
         SELECT commit_hash FROM commit_parents
          WHERE history_id = ? AND parent_hash = ?",
    )
    .bind(Uuid::now_v7().as_bytes().to_vec())
    .bind(hash(0xaa))
    .fetch_all(&pool)
    .await
    .unwrap();
    let plan: Vec<String> = rows
        .iter()
        .map(|row| row.get::<String, _>("detail"))
        .collect();
    assert!(
        plan.iter().any(|step| {
            step.contains("commit_parents_parent_idx")
                && step.contains("history_id=?")
                && step.contains("parent_hash=?")
        }),
        "reverse parent lookup must use the parent index, got {plan:?}"
    );
}

/// Root-tree deletes check `commits`.`root_hash` on the child side; without
/// the composite index each root cascade would scan the history's commits.
#[tokio::test]
async fn root_hash_lookups_use_the_child_index() {
    let pool = test_support::pool().await;
    let rows = sqlx::query(
        "EXPLAIN QUERY PLAN
         SELECT 1 FROM commits
          WHERE history_id = ? AND root_hash = ? LIMIT 1",
    )
    .bind(Uuid::now_v7().as_bytes().to_vec())
    .bind(hash(0xaa))
    .fetch_all(&pool)
    .await
    .unwrap();
    let plan: Vec<String> = rows
        .iter()
        .map(|row| row.get::<String, _>("detail"))
        .collect();
    assert!(
        plan.iter().any(|step| {
            step.contains("commits_root_hash_idx")
                && step.contains("history_id=?")
                && step.contains("root_hash=?")
        }),
        "root hash lookup must use the child index, got {plan:?}"
    );
}
