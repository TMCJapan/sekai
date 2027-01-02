# ADR-0060: Account roles and the admin page

- Status: Accepted
- Date: 2026-12-25

## Context

The site needs an administration page that only accounts holding the `admin`
role can open. Roles are independent of organization membership and provider
identities, so they need their own account-scoped table. The worker is the
authorization boundary: hiding a link or page in the browser cannot protect
admin data.

## Decision

### Schema

`migrations/0014_user_roles.sql` adds:

```sql
CREATE TABLE user_roles (
  user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  role TEXT NOT NULL,
  granted_by BLOB REFERENCES users (id) ON DELETE SET NULL,
  granted_at INTEGER NOT NULL,
  reason TEXT,
  PRIMARY KEY (user_id, role)
) STRICT;

-- Supports the admin listing's (display_name, id) ordering.
CREATE INDEX users_display_name_id_idx ON users (display_name, id);
```

The composite primary key allows several roles per account while keeping one
grant per `(user_id, role)`; deleting the account cascades its grants away,
and deleting the granter clears `granted_by` so other accounts keep their
grants without a dangling reference. `granted_by`, `granted_at`, and `reason`
record who granted the role, when (Unix milliseconds), and why. The index on
`users (display_name, id)` lets the admin listing page in order without
sorting the whole account table.

### API

- `GET /api/auth/session` gains a `roles` string array (empty for anonymous
  callers), so the site can show the admin entry only when appropriate.
- `GET /v1/admin/users?limit=<n>&offset=<n>` requires a signed-in caller
  with a `user_roles` row where `role = 'admin'`. It answers
  `401 unauthorized` when signed out, `403 forbidden` for a non-admin
  account, `422 invalid_limit`/`invalid_offset` for bad paging, and a
  viewer-private JSON object `{users, total, limit, offset}`. `users` is a
  bounded page of `{id, displayName, avatarUrl, createdAt, roles}` ordered
  by display name and account id (default 50 accounts, maximum 200), and
  `total` counts every account so the page can offer further loads. `total`
  is only computed and included for `offset=0`; later pages omit it so
  paging does not rescan the account count.

### Site

- `/admin` calls `GET /v1/admin/users` and lists accounts with their role
  badges and a link to the public profile, loading further pages on demand,
  deduplicating accounts by id and stopping when a page yields nothing new.
  Anonymous visitors are redirected to sign-in with the current path as
  `next`; a signed-in account without the role sees the 403 state.
- The account page shows an "Open admin" link only when the session carries
  the `admin` role.

## Consequences

- Authorization stays server-side; the session role list only controls UI
  affordances.
- Role assignment is stored but not editable through the API yet; bootstrap
  or change grants directly in D1 until a grant/revoke surface is designed.
- The account listing is paginated so the response stays bounded as the
  account table grows; the admin page loads further pages explicitly.
