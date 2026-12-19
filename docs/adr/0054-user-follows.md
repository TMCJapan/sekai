# ADR-0054: User follows

- Status: Accepted (follow counts are now read from `user_metadata`; see
  [ADR-0055](0055-entity-counts.md))
- Date: 2026-12-19

## Context

Public profiles should support Twitter-shaped follows: a signed-in account
can follow another account once, see whether it follows a profile, and read
the public following and follower lists. Accounts already live in the shared
D1 database (ADR-0044) and have public profiles (ADR-0050), but no relation
records who follows whom. As with repository stars (ADR-0048), a follow is a
plain many-to-many relation whose uniqueness rule and concurrency behavior
matter, and the profile page needs counts plus viewer-specific state from one
request.

## Decision

### Schema

`migrations/0008_user_follows.sql` adds:

```sql
CREATE TABLE user_follows (
    follower_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    followee_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL DEFAULT (unixepoch() * 1000),
    PRIMARY KEY (follower_id, followee_id),
    CHECK (follower_id <> followee_id)
) STRICT;

CREATE INDEX user_follows_followee_id_idx ON user_follows (followee_id);
```

The composite primary key is the one-follow-per-pair rule, so repeated or
concurrent inserts cannot duplicate a row. Both foreign keys cascade when an
account is deleted, and the `CHECK` plus the API refuse self-follows. The
primary key serves following counts and listings; the reverse index serves
followers for a followed account.

### API

- `GET /v1/users/:id` gains `followerCount`, `followingCount`, and
  `following` (whether the viewer follows this profile; `false` for
  anonymous callers). The profile read stays public and resolves the viewer
  from the optional session or bearer token. Because `following` depends on
  that credential, the response is `Cache-Control: private` and varies on
  `Cookie` and `Authorization` so shared caches cannot reuse one viewer's
  answer for another.
- `POST /v1/users/:id/follow` follows the account and answers
  `{following: true, followerCount, followingCount}`. `DELETE` removes the
  follow and answers `{following: false, followerCount, followingCount}`.
  Both require authentication (`401 unauthorized`) and pass the shared CSRF
  check (`origin::csrf_allows`). They answer `404 user_not_found` for an
  unknown or malformed id and `422 self_follow` for the caller's own id, and
  are idempotent: repeating either direction leaves the stored row alone.
  The write and the target's follow-state read run in one D1 batch (an
  implicit write transaction) so the response reports the authoritative
  post-write counts, including under concurrent toggles.
- `GET /v1/users/:id/following` and `GET /v1/users/:id/followers` are
  public JSON arrays of `{userId, displayName, avatarUrl}` ordered by
  display name and then account id. An unknown or malformed id answers
  `404 user_not_found`; an existing account without edges answers `200 []`.
  Provider identities and other private account details stay off the wire.

### Site

- The user profile header shows the counts as links:
  `<n> Following` / `<n> Followers` (Japanese: `<n> フォロー中` /
  `<n> 人のフォロワー`), navigating to `/users/:id/following` and
  `/users/:id/followers`. Another account's profile renders a follow toggle
  with `aria-pressed`; an anonymous click routes to
  `/login?next=<profile path>`. The toggle ignores responses that arrive
  after navigating to another profile, matching the repository star button.
  The signed-in viewer's own profile keeps the account-settings link
  instead of a follow button.
- The new shared page `/users/:id/following` or `/users/:id/followers`
  reads the profile and the active list, renders tab-like links between
  the two directions with their counts, and lists each account with an
  avatar (or initial fallback) and a link to its profile. Switching tabs
  reloads only the active list, keeping the profile and tabs visible while
  the panel loads; unknown accounts render the shared not-found state.

## Consequences

- Follow relationships become public through counts and the two listings,
  like stars and organization membership. There is no approval, blocking,
  or notification flow.
- Lists are unpaginated, matching the existing public listings; a future
  large account needs pagination or separate collection endpoints.
- The new static routes extend the existing `/users/:id` precedence rule for
  UUID-shaped paths.
