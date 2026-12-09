# ADR-0047: CLI bearer authentication for remote API calls

- Status: Accepted
- Date: 2026-12-10

## Context

`sekai auth login` stores a session credential per remote, but `sekai repo
create` still sent its `POST /v1/repos` anonymously, so the worker rejected
it whenever the organization was not public to create into (ADR-0045 left
this as a follow-up). The browser authenticates with the session cookie; a
CLI has no cookie jar, and the session store already accepts the device
flow's raw token through the same hash lookup.

The lookup path also needs to stay testable without a platform keyring, and
future credential sources (a CI environment token, for example) should not
change every command that talks to a remote.

## Decision

- The CLI exposes a `CredentialProvider` trait in `commands::remote` with an
  async `credential(&Url) -> Result<Option<Credential>>` method. The
  production `LocalCredentials` implementation reads the OS keyring or its
  owner-only fallback file on a blocking thread; tests can inject a fixed
  session.
- `repo create` composes `LocalCredentials`. A shared `authorize` helper
  rejects a missing or locally expired credential with advice to run
  `sekai auth login --remote <URL>`, then attaches the session as
  `Authorization: Bearer <token>`. `repo list` stays public because its
  `GET /v1/repos` endpoint is.
- The worker's `current_user_id` accepts `Authorization: Bearer <token>`
  before falling back to the browser session cookie. The bearer scheme is
  case-insensitive; malformed values and other schemes authenticate
  nothing. Both transports resolve through the existing session table and
  token-hash lookup, so no schema changes.

## Consequences

- `sekai repo create` now creates repositories as the signed-in account and
  the ADR-0045 follow-up is closed. Missing or expired local credentials fail
  before any request; a session revoked server-side still answers 401.
- Future authenticated commands reuse the trait and `authorize` helper
  instead of reaching for the keyring directly.
- The browser cookie flow and public read endpoints are unchanged.
  Refresh tokens, non-local credential sources, and granting browser
  preflights the `Authorization` header are out of scope.