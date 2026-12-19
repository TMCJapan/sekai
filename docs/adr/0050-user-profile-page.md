# ADR-0050: Public user profile page

- Status: Accepted (profile follow counts are now read from
  `user_metadata`; see [ADR-0055](0055-entity-counts.md))
- Date: 2026-12-13

## Context

The site needs a GitHub-shaped account page at `https://<host>/users/<id>`.
Accounts already exist in D1 with a display name, avatar, and join date, but
no endpoint exposes them publicly; only the signed-in `/api/auth/session`
returns the caller's profile. The public organization member listing
(ADR-0046) and repository stargazer listing (ADR-0049) deliberately omit
account ids, so neither can link to a profile. The `repository_stars` table
has a reverse index on `user_id` that ADR-0048 left unused.

## Decision

### API

- `GET /v1/users/:id` is public. It answers:

  ```json
  {
    "id": "<canonical UUID>",
    "displayName": "topi",
    "avatarUrl": null,
    "createdAt": "2026-12-13T00:00:00Z",
    "organizations": [{ "name": "my-org" }],
    "starredRepositories": [
      { "organization": "my-org", "name": "my-project", "description": null }
    ]
  }
  ```

  An unknown or malformed id answers `404 user_not_found`. The handler reads
  the profile, memberships, and stars in one D1 batch (three `SELECT`s); the
  account row decides existence. Organizations and repositories are ordered
  by name/address, matching the existing public listings. Provider
  identities, usernames, emails, and sessions stay off the wire.
- `GET /v1/organizations/:name/members` and
  `GET /v1/repos/:organization/:name/stargazers` now include `userId` in
  each entry. This supersedes ADR-0046's and ADR-0049's rule that account
  ids never appear in those public listings: the id is the public profile
  address, while display name and avatar remain the only profile fields
  they carry. Existing consumers that ignore unknown fields are unaffected.

### Site

- The history-mode route `/users/:id` is constrained to a canonical UUID
  shape, so a non-UUID `/users/<name>` still falls through to the
  organization/repository route instead of becoming a dead profile page.
- The page renders the avatar (with an initial fallback), display name,
  join date, account id, organization memberships, and starred
  repositories. Organization and repository rows link to their public
  pages; a signed-in viewer sees a link back to their account settings when
  the profile is their own. Unknown ids, server errors, and loading use the
  same card states as the organization and stargazer pages.
- Organization member names, stargazer names, and settings member names
  link to the user page. The account page links the signed-in visitor to
  their own public profile.

## Consequences

- An account id becomes a public locator. Display name, avatar, join date,
  organization memberships, and stars are public; the profile aggregates
  memberships and stars that were already individually public, making
  enumeration across organizations easier by design.
- The endpoint grows with the page. Organization and star lists are
  unpaginated like the existing public listings; a future large-profile
  page needs pagination or separate collection endpoints.
- The route is static, so `/users` and UUID-shaped `/users/<name>` paths
  take precedence over an organization named `users` and its repositories.
  Other `/users/<name>` paths still reach that organization's repository
  page. Static routes such as `/login` keep their existing precedence over
  organization names.