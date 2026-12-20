# ADR-0057: Organization follows

- Status: Accepted
- Date: 2026-12-19

## Context

Users can follow other users (ADR-0054), and organizations are public profile
pages with members and repositories. The site should let a signed-in user
follow an organization, learn how many users follow it, see the organizations
a user follows from the user's follow lists, and open an organization's
follower list. Unlike user-to-user follows, this relation is one-directional:
users follow organizations; organizations do not follow users or other
organizations.

## Decision

### Schema

`migrations/0011_organization_follows.sql` adds:

```sql
CREATE TABLE organization_follows (
    user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    organization_id BLOB NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL DEFAULT (unixepoch() * 1000),
    PRIMARY KEY (user_id, organization_id)
) STRICT;

CREATE INDEX organization_follows_organization_id_idx
    ON organization_follows (organization_id);
```

The composite primary key makes one follow per user and organization
idempotent and serves the user's followed-organization listing and viewer
state; the reverse index serves an organization's follower listing. Both
foreign keys cascade when either side is deleted.

The migration also extends the ADR-0055 metadata tables with
`user_metadata.following_organization_counts` (organizations the user
follows) and `organization_metadata.follower_counts` (users following the
organization). `AFTER INSERT` / `AFTER DELETE` triggers on
`organization_follows` update both columns in the same statement transaction,
including cascades; repeat inserts and absent deletes do not fire triggers,
so idempotent calls leave counts unchanged. Decrements guard `> 0` and the
column `CHECK`s keep values non-negative.

### API

- `GET /v1/organizations/:name` gains `followerCount` and `following`
  (whether the viewer follows this organization; `false` for anonymous
  callers). The response is viewer-dependent, so it is `Cache-Control:
  private` and varies on `Cookie` and `Authorization`, like the user profile.
- `POST /v1/organizations/:name/follow` follows the organization and answers
  `{following: true, followerCount}`. `DELETE` removes the follow and answers
  `{following: false, followerCount}`. Both require authentication
  (`401 unauthorized`) and pass the shared CSRF check
  (`origin::csrf_allows`). They answer `404 organization_not_found` for an
  unknown name and are idempotent: repeating either direction leaves the
  stored row alone. The write and the post-write detail read run in one D1
  batch, so the response reports the authoritative follower count including
  under concurrent toggles.
- `GET /v1/organizations/:name/followers` is a public JSON array of
  `{userId, displayName, avatarUrl}` ordered by display name and then account
  id. An unknown name answers `404 organization_not_found`; an existing
  organization without followers answers `200 []`.
- `GET /v1/users/:id` gains `followingOrganizationCount` from
  `user_metadata`.
- `GET /v1/users/:id/following/organizations` is a public JSON array of
  `{name}` ordered by organization name. An unknown or malformed id answers
  `404 user_not_found`; an existing account without followed organizations
  answers `200 []`.

### Site

- The organization page shows its follower count as a link to
  `/organizations/:name/followers` and renders a follow toggle with
  `aria-pressed`. An anonymous click routes to `/login?next=<organization
  path>`; the toggle ignores responses that arrive after navigating to
  another organization, matching the user-follow and repository-star buttons.
  Signed-in members keep their settings link alongside the follow button.
- `/organizations/:name/followers` is a public page that lists follower
  profiles with avatars (or initial fallbacks) and links to their user pages.
  Unknown organizations show the shared not-found state; existing
  organizations without followers show an empty list. The path lives under
  `/organizations/` so `/:org/:repo` remains reserved for repository pages.
- The shared user follow page (`/users/:id/following` and
  `/users/:id/followers`) gains an Organizations tab linking to
  `/users/:id/following/organizations`. It lists followed organizations in
  name order with their initial mark and a link to each organization page,
  and shows counts and empty/error states like the other tabs. Switching tabs
  reloads only the active list, keeping the profile and tabs visible.

## Consequences

- The one-directional relation keeps the wire and UI simple: there is no
  organization-to-user or organization-to-organization follow surface.
- Follow lists remain unpaginated, matching the existing public listings; a
  future large account or organization needs pagination or separate
  collection endpoints.
- The new static routes preserve the existing `/users/:id` UUID precedence
  and reserve `/organizations/:name/followers` ahead of the two-segment
  repository route.
