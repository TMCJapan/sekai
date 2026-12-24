# ADR-0058: Account roles and the admin page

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

`migrations/0013_user_roles.sql` adds:

```sql
CREATE TABLE user_roles (
  user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  role TEXT NOT NULL,
  granted_by BLOB REFERENCES users (id),
  granted_at INTEGER NOT NULL,
  reason TEXT,
  PRIMARY KEY (user_id, role)
) STRICT;
```

The composite primary key allows several roles per account while keeping one
grant per `(user_id, role)`; deleting the account cascades its grants away.
`granted_by`, `granted_at`, and `reason` record who granted the role, when
(Unix milliseconds), and why.

### API

- `GET /api/auth/session` gains a `roles` string array (empty for anonymous
  callers), so the site can show the admin entry only when appropriate.
- `GET /v1/admin/users` requires a signed-in caller with a `user_roles` row
  where `role = 'admin'`. It answers `401 unauthorized` when signed out,
  `403 forbidden` for a non-admin account, and a viewer-private JSON array
  of `{id, displayName, avatarUrl, createdAt, roles}` ordered by display
  name and account id.

### Site

- `/admin` calls `GET /v1/admin/users` and lists every account with its role
  badges and a link to the public profile. Anonymous visitors are redirected
  to sign-in; a signed-in account without the role sees the 403 state.
- The account page shows an "Open admin" link only when the session carries
  the `admin` role.

## Consequences

- Authorization stays server-side; the session role list only controls UI
  affordances.
- Role assignment is stored but not editable through the API yet; bootstrap
  or change grants directly in D1 until a grant/revoke surface is designed.
- The account listing is unpaginated, matching other listings; a future large
  deployment needs pagination.
