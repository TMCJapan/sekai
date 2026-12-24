# ADR-0045: Organizations, membership, and repository ownership

- Status: Accepted (organization membership counts and the last-member guard
  now use `organization_metadata`; see [ADR-0055](0055-entity-counts.md))
- Date: 2026-12-09

## Context

ADR-0044 stored `repositories.organization` as free TEXT, and ADR-0042
deliberately left authentication and ownership out of the repository
surface. The site now has accounts, but `/new` still accepted any
organization name typed by the user, and nothing related a row to the
account that created it. The site needs an organization creation page and
a repository form that offers only organizations the signed-in user
belongs to.

## Decision

### Schema

`0001_repositories.sql` defines organizations and the repository registry:

```sql
CREATE TABLE organizations (
    id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    name TEXT NOT NULL UNIQUE
) STRICT;

CREATE TABLE repositories (
    id BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    organization BLOB NOT NULL REFERENCES organizations (id),
    name TEXT NOT NULL,
    description TEXT,
    UNIQUE (organization, name)
) STRICT;
```

`0003_organization_members.sql` adds the user join after
`0002_auth.sql` creates `users`:

```sql
CREATE TABLE organization_members (
    organization_id BLOB NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    PRIMARY KEY (organization_id, user_id)
) STRICT;
```

Organization ids and repository ids are both immutable UUID v7 values in a
16-byte BLOB. The wire keeps using the organization name; the foreign key
keeps renames independent of repository identity. Existing databases are
not migrated: the schema is pre-release and an environment that already
applied the older `0001` must be recreated.

### API and site

- `GET /v1/organizations` lists only the organizations the session user
  belongs to, in name order.
- `POST /v1/organizations` validates the shared name grammar plus an
  organization-only minimum length of 8 characters, inserts the
  organization and the creator's membership in one D1 batch, and reports
  `409 organization_exists` for a name already taken by someone else. The
  minimum is enforced by the API function rather than a SQL CHECK so it
  can change without a migration.
- `POST /v1/repos` now requires a session, resolves the organization name
  to its id, and refuses a user who is not a member (`403
  not_organization_member`) or an unknown organization (`404
  organization_not_found`). The repository response still spells the
  organization name by joining the row.
- The site adds `/organizations/new` and turns the `/new` organization
  field into a `<select>` populated from `GET /v1/organizations`. An empty
  list links to the organization form.

`GET /v1/repos` remains public and unchanged on the wire.

## Consequences

- Membership is enforced by the server, not only by the selector. The CLI's
  `repo create` still uses its unauthenticated HTTP client, so it cannot
  create a repository until CLI authentication (or a bearer token) lands;
  that is a follow-up rather than a silent anonymous bypass.
- The repository listing joins organizations, so every stored repository
  requires an organization row. Existing pre-release databases are
  recreated rather than migrated.
- Organization authorization lives in the same session cookie boundary as
  `/api/auth`; no new crate dependency is introduced.
- Membership is a plain user–organization join with no roles yet.
  Invitations, role changes, and removal endpoints are out of scope.