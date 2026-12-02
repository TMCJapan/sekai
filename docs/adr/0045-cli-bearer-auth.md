# ADR-0045: CLI bearer authentication with `auth login --with-token`

- Status: Accepted
- Date: 2026-12-02

## Context

ADR-0041 leaves authentication to a reverse proxy, but the worker now has
real accounts (ADR-0042 follow-ups) and the CLI talks to `/v1/repos`
directly. Future remote operations - starting with `repo create` - must
identify the caller, and the CLI needs a way to obtain and retain a
credential for a remote. A browser session cookie is unsuitable: it is
`HttpOnly` (the CLI cannot read it) and arrives only as a cookie, not as
a bearer value the CLI can store.

The CLI has no global settings: ADR-0040 deliberately scopes
`config.toml` to one store. Rather than introduce a second, parallel
credential file, remote tokens belong to that store config too. The cost
is that authentication is store-scoped: `auth login` requires an
initialized store, and a `repo` command run outside any store stays
unauthenticated.

`gh auth login --with-token` establishes the shape to mirror: read the
secret from stdin, verify it against the server, and store it locally.
Interactive sign-in is a separate flow and is not part of this decision.

## Decision

### Sessions are the only credential

No schema change: `sessions` already stores exactly what a bearer token
needs - a hashed secret, its owning user, created/last-seen/expiry times,
and a user agent. A browser cookie and a CLI token are the same
credential, so both live in the table with no `kind`, label, or other
discriminator. A session token authenticates through either transport: a
cookie is one way to present it, `Authorization: Bearer` is another. The
account's session list and revoke endpoint therefore cover every
credential the user owns.

`POST /api/auth/sessions` mints an additional session for the signed-in
account and returns the plaintext exactly once; OAuth login keeps
creating a cookie session the same way. Only the SHA-256 hash is stored,
and no prefix or label distinguishes a CLI token from a browser token.
The existing 30-day sliding expiry and hourly `last_seen_at` touch apply
to both.

Session endpoints (cookie-authenticated, origin-checked like the existing
logout/revoke routes):

| Method | Path                     | Result                                       |
| ------ | ------------------------ | -------------------------------------------- |
| POST   | `/api/auth/sessions`     | 201 session record including plaintext token |
| GET    | `/api/auth/sessions`     | `{"sessions": [...]}` without secrets        |
| DELETE | `/api/auth/sessions/:id` | `{"ok": true}` or 400                        |

No name or label is stored: the user agent, when present, is the only
descriptor, exactly as for a browser session. The site account page
(outside this repository) is the intended UI; the API is usable with
curl today.

### Bearer verification

`GET /v1/auth/me` accepts `Authorization: Bearer <token>` and answers
`{"id", "display_name", "avatar_url"}` in `snake_case`, matching every
other `/v1` payload. A missing, malformed, unknown, or revoked token is
401 with the API-wide `{"code", "message"}` body and
`WWW-Authenticate: Bearer`. The handler shares the account lookup with
future `/v1` resources: authentication is account identity only, and
authorization (ownership of an organization/repository) stays a
per-endpoint decision.

### CLI credentials

`sekai auth login --with-token --remote <URL>` reads exactly one token
from standard input (surrounding whitespace is trimmed; embedded
whitespace and control characters are refused), sends it to
`/v1/auth/me`, and only then writes the credential to the store named by
`--store` (default `.sekai`). `--remote` is required and http(s)-only,
like the `repo` commands. `sekai auth logout --remote <URL>` removes the
credential from that store. Both open the store exclusively and fail
when it has not been initialized. Logout does not call the server: the
token stays valid until revoked from the account's session API, which is
where the user can see every session.

Credentials live in the store's existing `config.toml`, never in a
separate global file:

```toml
[credentials."http://localhost:8787"]
token = "<session token>"
user = "Alice"
```

`sekai-storage-local` owns the shape: `Config { credentials: Credentials }`
with one table entry per normalized remote base URL (no trailing slash,
so `http://host` and `http://host/` name one remote). The section is
deliberately absent from `ConfigKey`, so `sekai config --list` never
prints a token. On Unix the config file is written owner-only (0600)
because it now holds secrets; the write keeps the existing temporary
sibling plus `fsync` plus `rename`. Parse errors report the parser
message but not the source snippet, which can quote a token line.

`repo create` and `repo list` attach the stored bearer for their
`--remote` when the store exists; reading it opens the store briefly, so
a locked or malformed config fails loudly instead of silently dropping
auth. An explicit `organization/name` still runs without a store
(unauthenticated), as in ADR-0042, so a missing store never blocks the
command; the worker does not require the token yet.

### JSON contract

The new `auth` command follows the `docs/json.md` envelope:

```jsonc
// auth login
{"remote": "http://localhost:8787",
 "user": {"id": "...", "display_name": "Alice", "avatar_url": null}}
// auth logout
{"remote": "http://localhost:8787"}
```

The token never appears in output. Human mode prints
`Logged in to <remote> as <name>` and `Logged out of <remote>`.

### Dependencies

No new dependency: the CLI already depends on `sekai-storage-local`,
which owns the TOML config format and the `Credentials` type. No
pure/no_std layer changes.

## Consequences

- Remote operations can authenticate from scripts without a browser
  cookie.
- Credentials are store-scoped: each store needs its own `auth login`,
  and an explicit `repo organization/name` outside a store stays
  unauthenticated until the server enforces bearer auth.
- Tokens are revocable per device, hashed at rest, and stored in the
  store's owner-only config beside the history, not in the world
  directory. A user can hold several tokens across stores and machines.
- Browser and CLI sessions are one credential model: same table, same
  30-day sliding expiry, same list and revoke endpoints. A CLI token can
  be presented in a cookie and a browser session token can be presented
  as a bearer; the transport is not a privilege boundary.
- No token labels or kind metadata exist. The user agent recorded at
  creation is the only descriptor in the session list, so a CLI token is
  otherwise indistinguishable from a browser session.
- Out of scope: interactive OAuth/device login, token labels/scopes,
  custom expiry, server-side revocation from the CLI, OS keyring storage,
  and enforcing bearer auth on `/v1/repos`. Enforcement is a follow-up
  that only needs the existing lookup helper plus a 401 on the protected
  routes.