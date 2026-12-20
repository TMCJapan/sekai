//! Metadata-maintenance tests for `0009_entity_metadata.sql` and
//! `0011_organization_follows.sql` (ADR-0055, ADR-0057).
//!
//! The `user_metadata`, `organization_metadata`, and `repository_metadata`
//! tables are the single read path for public relation counts, so their
//! triggers must track every follow, star, membership, organization follow,
//! and repository change in both directions, including cascades, and the
//! migrations must backfill entities and relations that predate the triggers.

use sqlx::Row;
use sqlx::sqlite::SqlitePool;
use uuid::Uuid;

use crate::routes::test_support;

const ENTITY_METADATA_MIGRATION: &str = include_str!("../../migrations/0009_entity_metadata.sql");
const ORGANIZATION_FOLLOWS_MIGRATION: &str =
    include_str!("../../migrations/0011_organization_follows.sql");

async fn user_metadata(pool: &SqlitePool, user: &Uuid) -> (i64, i64, i64, i64, i64) {
    let row = sqlx::query(
        "SELECT follower_counts, following_user_counts, organizations_counts, starred_counts,
                following_organization_counts
         FROM user_metadata
         WHERE user_id = ?",
    )
    .bind(user.as_bytes().to_vec())
    .fetch_one(pool)
    .await
    .unwrap();
    (
        row.get("follower_counts"),
        row.get("following_user_counts"),
        row.get("organizations_counts"),
        row.get("starred_counts"),
        row.get("following_organization_counts"),
    )
}

async fn organization_metadata(pool: &SqlitePool, organization: &Uuid) -> (i64, i64, i64) {
    let row = sqlx::query(
        "SELECT member_counts, repositories_counts, follower_counts
         FROM organization_metadata
         WHERE organization_id = ?",
    )
    .bind(organization.as_bytes().to_vec())
    .fetch_one(pool)
    .await
    .unwrap();
    (
        row.get("member_counts"),
        row.get("repositories_counts"),
        row.get("follower_counts"),
    )
}

async fn repository_metadata(pool: &SqlitePool, repository: &Uuid) -> i64 {
    sqlx::query_scalar("SELECT star_counts FROM repository_metadata WHERE repository_id = ?")
        .bind(repository.as_bytes().to_vec())
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn follow(pool: &SqlitePool, follower: &Uuid, followee: &Uuid) {
    sqlx::query(
        "INSERT INTO user_follows (follower_id, followee_id)
         VALUES (?, ?)
         ON CONFLICT (follower_id, followee_id) DO NOTHING",
    )
    .bind(follower.as_bytes().to_vec())
    .bind(followee.as_bytes().to_vec())
    .execute(pool)
    .await
    .unwrap();
}

async fn star(pool: &SqlitePool, repository: &Uuid, user: &Uuid) {
    sqlx::query(
        "INSERT INTO repository_stars (repository_id, user_id)
         VALUES (?, ?)
         ON CONFLICT (repository_id, user_id) DO NOTHING",
    )
    .bind(repository.as_bytes().to_vec())
    .bind(user.as_bytes().to_vec())
    .execute(pool)
    .await
    .unwrap();
}

async fn join(pool: &SqlitePool, organization: &Uuid, user: &Uuid) {
    sqlx::query(
        "INSERT INTO organization_members (organization_id, user_id)
         VALUES (?, ?)
         ON CONFLICT (organization_id, user_id) DO NOTHING",
    )
    .bind(organization.as_bytes().to_vec())
    .bind(user.as_bytes().to_vec())
    .execute(pool)
    .await
    .unwrap();
}

async fn follow_organization(pool: &SqlitePool, user: &Uuid, organization: &Uuid) {
    sqlx::query(
        "INSERT INTO organization_follows (user_id, organization_id)
         VALUES (?, ?)
         ON CONFLICT (user_id, organization_id) DO NOTHING",
    )
    .bind(user.as_bytes().to_vec())
    .bind(organization.as_bytes().to_vec())
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn backfills_entities_and_relations_that_predate_the_metadata_tables() {
    let pool = test_support::pool_before_entity_metadata().await;
    let organization = Uuid::now_v7();
    let repository = Uuid::now_v7();
    let alice = Uuid::now_v7();
    let bob = Uuid::now_v7();
    let carol = Uuid::now_v7();
    test_support::seed_organization(&pool, &organization, "my-org").await;
    test_support::seed_user(&pool, &alice, "alice").await;
    test_support::seed_user(&pool, &bob, "bob").await;
    test_support::seed_user(&pool, &carol, "carol").await;
    let history = Uuid::now_v7();
    test_support::seed_history(&pool, &history).await;
    test_support::seed_repository(&pool, &organization, &repository, &history, "repo").await;

    follow(&pool, &alice, &bob).await;
    follow(&pool, &carol, &bob).await;
    star(&pool, &repository, &alice).await;
    star(&pool, &repository, &carol).await;
    join(&pool, &organization, &alice).await;
    join(&pool, &organization, &bob).await;

    sqlx::raw_sql(ENTITY_METADATA_MIGRATION)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql(ORGANIZATION_FOLLOWS_MIGRATION)
        .execute(&pool)
        .await
        .unwrap();

    assert_eq!(user_metadata(&pool, &bob).await, (2, 0, 1, 0, 0));
    assert_eq!(user_metadata(&pool, &alice).await, (0, 1, 1, 1, 0));
    assert_eq!(user_metadata(&pool, &carol).await, (0, 1, 0, 1, 0));
    assert_eq!(organization_metadata(&pool, &organization).await, (2, 1, 0));
    assert_eq!(repository_metadata(&pool, &repository).await, 2);
}

#[tokio::test]
async fn triggers_keep_relations_idempotent_and_adjust_both_sides() {
    let pool = test_support::pool().await;
    let organization = Uuid::now_v7();
    let repository = Uuid::now_v7();
    let alice = Uuid::now_v7();
    let bob = Uuid::now_v7();
    test_support::seed_organization(&pool, &organization, "my-org").await;
    test_support::seed_user(&pool, &alice, "alice").await;
    test_support::seed_user(&pool, &bob, "bob").await;
    let history = Uuid::now_v7();
    test_support::seed_history(&pool, &history).await;
    test_support::seed_repository(&pool, &organization, &repository, &history, "repo").await;

    // Every entity has a metadata row even with no relations yet.
    assert_eq!(user_metadata(&pool, &alice).await, (0, 0, 0, 0, 0));
    assert_eq!(organization_metadata(&pool, &organization).await, (0, 1, 0));
    assert_eq!(repository_metadata(&pool, &repository).await, 0);

    // Repeating a follow is a no-op through the uniqueness rule, so the
    // counters must stay at one while the edge exists.
    follow(&pool, &alice, &bob).await;
    follow(&pool, &alice, &bob).await;
    assert_eq!(user_metadata(&pool, &bob).await, (1, 0, 0, 0, 0));
    assert_eq!(user_metadata(&pool, &alice).await, (0, 1, 0, 0, 0));
    sqlx::query("DELETE FROM user_follows WHERE follower_id = ? AND followee_id = ?")
        .bind(alice.as_bytes().to_vec())
        .bind(bob.as_bytes().to_vec())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(user_metadata(&pool, &bob).await, (0, 0, 0, 0, 0));
    assert_eq!(user_metadata(&pool, &alice).await, (0, 0, 0, 0, 0));
    let second_delete =
        sqlx::query("DELETE FROM user_follows WHERE follower_id = ? AND followee_id = ?")
            .bind(alice.as_bytes().to_vec())
            .bind(bob.as_bytes().to_vec())
            .execute(&pool)
            .await
            .unwrap();
    assert_eq!(second_delete.rows_affected(), 0);
    assert_eq!(user_metadata(&pool, &bob).await, (0, 0, 0, 0, 0));

    star(&pool, &repository, &alice).await;
    star(&pool, &repository, &alice).await;
    assert_eq!(repository_metadata(&pool, &repository).await, 1);
    assert_eq!(user_metadata(&pool, &alice).await, (0, 0, 0, 1, 0));

    join(&pool, &organization, &alice).await;
    join(&pool, &organization, &alice).await;
    assert_eq!(organization_metadata(&pool, &organization).await, (1, 1, 0));
    assert_eq!(user_metadata(&pool, &alice).await, (0, 0, 1, 1, 0));

    follow_organization(&pool, &alice, &organization).await;
    follow_organization(&pool, &alice, &organization).await;
    assert_eq!(organization_metadata(&pool, &organization).await, (1, 1, 1));
    assert_eq!(user_metadata(&pool, &alice).await, (0, 0, 1, 1, 1));

    // A repository delete cascades its stars; the star trigger decrements
    // the user's starred count and the repository metadata row disappears.
    sqlx::query("DELETE FROM repositories WHERE id = ?")
        .bind(repository.as_bytes().to_vec())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(user_metadata(&pool, &alice).await, (0, 0, 1, 0, 1));
    assert_eq!(organization_metadata(&pool, &organization).await, (1, 0, 1));
    let deleted_repository_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM repository_metadata WHERE repository_id = ?")
            .bind(repository.as_bytes().to_vec())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(deleted_repository_rows, 0);
}

#[tokio::test]
async fn organization_follow_edges_are_idempotent_and_decrement_both_sides() {
    let pool = test_support::pool().await;
    let organization = Uuid::now_v7();
    let alice = Uuid::now_v7();
    test_support::seed_organization(&pool, &organization, "my-org").await;
    test_support::seed_user(&pool, &alice, "alice").await;

    follow_organization(&pool, &alice, &organization).await;
    follow_organization(&pool, &alice, &organization).await;
    assert_eq!(organization_metadata(&pool, &organization).await, (0, 0, 1));
    assert_eq!(user_metadata(&pool, &alice).await, (0, 0, 0, 0, 1));

    for expected_rows in [1, 0] {
        let deleted = sqlx::query(
            "DELETE FROM organization_follows WHERE user_id = ? AND organization_id = ?",
        )
        .bind(alice.as_bytes().to_vec())
        .bind(organization.as_bytes().to_vec())
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(deleted.rows_affected(), expected_rows);
    }
    assert_eq!(organization_metadata(&pool, &organization).await, (0, 0, 0));
    assert_eq!(user_metadata(&pool, &alice).await, (0, 0, 0, 0, 0));
}

#[tokio::test]
async fn account_deletes_clean_up_their_metadata_and_cascade_to_others() {
    let pool = test_support::pool().await;
    let organization = Uuid::now_v7();
    let repository = Uuid::now_v7();
    let alice = Uuid::now_v7();
    let bob = Uuid::now_v7();
    test_support::seed_organization(&pool, &organization, "my-org").await;
    test_support::seed_user(&pool, &alice, "alice").await;
    test_support::seed_user(&pool, &bob, "bob").await;
    let history = Uuid::now_v7();
    test_support::seed_history(&pool, &history).await;
    test_support::seed_repository(&pool, &organization, &repository, &history, "repo").await;

    follow(&pool, &alice, &bob).await;
    star(&pool, &repository, &alice).await;
    join(&pool, &organization, &alice).await;
    follow_organization(&pool, &alice, &organization).await;

    sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(alice.as_bytes().to_vec())
        .execute(&pool)
        .await
        .unwrap();

    let alice_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_metadata WHERE user_id = ?")
            .bind(alice.as_bytes().to_vec())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(alice_rows, 0);
    assert_eq!(user_metadata(&pool, &bob).await, (0, 0, 0, 0, 0));
    assert_eq!(repository_metadata(&pool, &repository).await, 0);
    assert_eq!(organization_metadata(&pool, &organization).await, (0, 1, 0));
}

#[tokio::test]
async fn organization_deletes_clean_up_their_metadata_and_cascade_to_members() {
    let pool = test_support::pool().await;
    let organization = Uuid::now_v7();
    let alice = Uuid::now_v7();
    let bob = Uuid::now_v7();
    test_support::seed_organization(&pool, &organization, "my-org").await;
    test_support::seed_user(&pool, &alice, "alice").await;
    test_support::seed_user(&pool, &bob, "bob").await;
    join(&pool, &organization, &alice).await;
    join(&pool, &organization, &bob).await;
    follow_organization(&pool, &alice, &organization).await;

    sqlx::query("DELETE FROM organizations WHERE id = ?")
        .bind(organization.as_bytes().to_vec())
        .execute(&pool)
        .await
        .unwrap();

    let organization_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM organization_metadata WHERE organization_id = ?")
            .bind(organization.as_bytes().to_vec())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(organization_rows, 0);
    assert_eq!(user_metadata(&pool, &alice).await, (0, 0, 0, 0, 0));
    assert_eq!(user_metadata(&pool, &bob).await, (0, 0, 0, 0, 0));
}
