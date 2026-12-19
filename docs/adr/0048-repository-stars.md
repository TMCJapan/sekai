# ADR-0048: One star per account and repository

- Status: Accepted (star counts are now read from `repository_metadata`; see
  [ADR-0055](0055-entity-counts.md))
- Date: 2026-12-11

## Context

Hosted repositories should support GitHub-shaped stars: any signed-in
account can star a repository once, unstar it, and see the total. The
repository registry and accounts already live in the same D1 database
(ADR-0044, ADR-0045), but the site's repository page has no dedicated
record endpoint and only the listing, so it cannot know whether the
viewer starred a repository. A star is a plain many-to-many relation and
needs no new dependency; the uniqueness rule is the interesting part
because repeated or concurrent toggles must not create duplicates.

## Decision

### Schema

`migrations/0005_repository_stars.sql` adds:

```sql
CREATE TABLE repository_stars (
    repository_id BLOB NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL DEFAULT (unixepoch() * 1000),
    PRIMARY KEY (repository_id, user_id)
) STRICT;

CREATE INDEX repository_stars_user_id_idx ON repository_stars (user_id);
```

The composite primary key *is* the one-star-per-account rule, so a
repeated insert conflicts and a concurrent pair cannot both succeed. The
foreign keys cascade, reclaiming stars with their repository or account.
The reverse index serves future "repositories this account starred"
reads; per-repository counts already use the primary key prefix.

### API

- `GET /v1/repos/:organization/:name` returns
  `{organization, name, description, starCount, starred}`. It stays
  public; when a session or bearer token is present, `starred` reflects
  that account, otherwise it is `false`.
- `POST /v1/repos/:organization/:name/star` stars the repository for the
  signed-in account and answers `{starred: true, starCount}`.
- `DELETE /v1/repos/:organization/:name/star` removes it and answers
  `{starred: false, starCount}`.

Both writes require authentication (`401 unauthorized`) and pass the
shared CSRF check: a cookie-authenticated request must carry an origin
the CORS boundary allowed (`403 invalid_origin` otherwise), while an
explicit bearer token is exempt because it is not an ambient credential
(a cross-site form cannot set it, and a cross-site fetch with it triggers
a preflight the boundary already gates). Repository creation and the
organization writes enforce the same rule (`origin::csrf_allows`). The
writes answer `404 repository_not_found` for an unknown address and are
idempotent: repeating either direction leaves the stored row alone. The
write resolves the repository id by address inside the statement, so no
separate existence read is needed; a missing address writes nothing and
the empty detail read is the 404. The write and a `SELECT_REPO_DETAIL`
read run in one D1 batch (an implicit write transaction), so the response
reports the authoritative post-write `starred`/`starCount` - correct even
under concurrent toggles - and a failed read can never leave a committed
write reported as an error. The button updates without a second round
trip. `PUT` is not used; the existing CORS method list already carries
`POST` and `DELETE`.

### Site

The repository page reads the detail endpoint and renders a star toggle
in the header: outlined when unstarred, filled and inverted when starred,
with the count inside the button. The button uses `aria-pressed` and an
accessible label that names the action. An anonymous click routes to
`/login?next=<repository path>`; the login page forwards `next` through
the OAuth start so the repository page returns after sign-in. The toggle
captures the page's load generation before awaiting and ignores any
response or error that arrives after the viewer navigated to another
repository, so a late star never clobbers the newly loaded page or clears
its pending state.

## Consequences

- Star counts are public, like repository records. ADR-0049 adds the
  public stargazer listing, and ADR-0050 uses the reverse index on the
  public user profile; there is still no activity feed or pagination.
- The detail endpoint also replaces the repository page's workaround of
  scanning the organization listing, and it gives future repository
  pages a place to grow without widening `GET /v1/repos`.
- Star writes share the session-cookie/bearer boundary of repository
  creation and the organization writes, now enforced by one shared CSRF
  check (`origin::csrf_allows`); no roles, visibility rules, or
  notifications are added.