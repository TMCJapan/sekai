# ADR-0055: Entity metadata tables for relation counts

- Status: Accepted (extended with organization follow columns by
  [ADR-0057](0057-organization-follows.md))
- Date: 2026-12-19

## Context

ADR-0048, ADR-0050, and ADR-0054 read public counts with correlated
`SELECT COUNT(*)` subqueries over `repository_stars`, `user_follows`, and
`organization_members`. D1 bills rows read by scanning rather than the rows
returned, so a profile load or follow toggle costs O(followers + following),
a repository detail or star toggle costs O(stars), and the organization
last-member guard scans membership rows. Every growing relation has the same
problem, including future ones such as organization follows.

Counts should live in dedicated per-entity metadata rows with typed columns,
so a lookup is one primary-key row read and new counts add a column rather
than another relation scan or a generic key/value lookup.

## Decision

### Schema

`migrations/0009_entity_metadata.sql` adds three one-row-per-entity tables:

```sql
CREATE TABLE user_metadata (
    user_id BLOB NOT NULL PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    follower_counts INTEGER NOT NULL DEFAULT 0 CHECK (follower_counts >= 0),
    following_user_counts INTEGER NOT NULL DEFAULT 0 CHECK (following_user_counts >= 0),
    organizations_counts INTEGER NOT NULL DEFAULT 0 CHECK (organizations_counts >= 0),
    starred_counts INTEGER NOT NULL DEFAULT 0 CHECK (starred_counts >= 0)
) STRICT;

CREATE TABLE organization_metadata (
    organization_id BLOB NOT NULL PRIMARY KEY REFERENCES organizations (id) ON DELETE CASCADE,
    member_counts INTEGER NOT NULL DEFAULT 0 CHECK (member_counts >= 0),
    repositories_counts INTEGER NOT NULL DEFAULT 0 CHECK (repositories_counts >= 0)
) STRICT;

CREATE TABLE repository_metadata (
    repository_id BLOB NOT NULL PRIMARY KEY REFERENCES repositories (id) ON DELETE CASCADE,
    star_counts INTEGER NOT NULL DEFAULT 0 CHECK (star_counts >= 0)
) STRICT;
```

Column meanings:

| Table                   | Column                   | Source relation                              |
| ----------------------- | ------------------------ | -------------------------------------------- |
| `user_metadata`         | `follower_counts`        | `user_follows.followee_id`                   |
| `user_metadata`         | `following_user_counts`  | `user_follows.follower_id`                   |
| `user_metadata`         | `organizations_counts`   | `organization_members.user_id`               |
| `user_metadata`         | `starred_counts`         | `repository_stars.user_id`                   |
| `organization_metadata` | `member_counts`          | `organization_members.organization_id`       |
| `organization_metadata` | `repositories_counts`    | `repositories.organization`                  |
| `repository_metadata`   | `star_counts`            | `repository_stars.repository_id`             |

The migration backfills one metadata row for every existing entity, then
installs `AFTER INSERT` triggers on `users`, `organizations`, and
`repositories` to create zeroed metadata rows, and `AFTER INSERT` /
`AFTER DELETE` triggers on every relation table. The relation triggers
upsert increments or decrements the affected columns for both sides in the
same statement transaction, so a write and its counter update are atomic.
SQLite fires the delete triggers during `ON DELETE CASCADE`, so deleting an
account, repository, or organization adjusts the surviving entities'
columns; the metadata tables' own foreign keys delete the removed entity's
row. A repeat insert (`ON CONFLICT DO NOTHING`) and an absent delete do not
fire triggers, so idempotent requests leave counts unchanged. Decrements
guard `> 0` and the column `CHECK`s keep values non-negative.

### Read paths

- `GET /v1/users/:id` reads `follower_count` and `following_count` from
  `user_metadata` via a primary-key `LEFT JOIN`; the viewer's `following`
  flag still uses an `EXISTS` lookup against the composite primary key.
- `POST`/`DELETE /v1/users/:id/follow` reads the same two columns in its
  post-write batch, so the response still reports post-write counts.
- `GET /v1/repos/:organization/:name` and `POST`/`DELETE .../star` read
  `repository_metadata.star_counts`; the `starred` flag remains a
  primary-key `EXISTS`.
- `DELETE /v1/organizations/:name/members/:user_id` guards the last member
  with `organization_metadata.member_counts` instead of counting rows.
- Wire shapes and the site are unchanged. The user profile still carries
  its organization and starred-repository lists, which remain scans of the
  returned collection; their metadata counts are kept for future slimmer
  payloads.

### Future relations

A new relation such as organization follows adds a column to the matching
metadata table (for example `organization_metadata.follower_counts` and
`user_metadata.following_organization_counts`, as in ADR-0057) and triggers
updating it, keeping the existing primary-key row-read shape. Readers read
the column rather than aggregating the relation table.

## Consequences

- Follow, star, member, and last-member reads become a single primary-key
  row lookup instead of scans proportional to relation size.
- Relation writes add metadata column updates (two sides for follows, stars,
  and memberships; one for repository creation), increasing D1 rows written
  per toggle while leaving read-heavy profile/detail traffic cheap.
- Every entity has exactly one metadata row, so reads do not need to
  missing-row fallback beyond a defensive `COALESCE`, and entity deletion
  cleans up automatically through the metadata foreign keys.
- The tables are triggers-maintained derived state; application code must
  not update them separately. A structural relation change outside SQL
  triggers would need a reconciliation backfill.
- The metadata tables are additive to the existing ADRs' schemas; their
  public wire contracts remain in force, only their count reads now consult
  this table.
