# ADR-0046: Public organization page and member listing

- Status: Accepted; the public member listing now includes account ids
  ([ADR-0050](0050-user-profile-page.md))
- Date: 2026-12-09

## Context

The site needs a GitHub-shaped organization page at
`https://<host>/<organization-name>` that lists the organization's
repositories and members. Repository summaries are already public through
`GET /v1/repos?organization=<name>` (ADR-0043), but nothing exposes an
organization's existence or its member list. Without an existence check, an
unknown name would look the same as an organization with no repositories.

## Decision

Add two public read endpoints beside the existing organization surface:

- `GET /v1/organizations/:name` answers `{"name": "<name>"}` or
  `404 organization_not_found`.
- `GET /v1/organizations/:name/members` answers an array of
  `{"displayName", "avatarUrl"}` profiles in display-name order, or
  `404 organization_not_found`. An existing organization with no members
  answers an empty array.

Members are public profiles only: display name and avatar, the same fields
the account page already presents. Provider identities and emails never
appear on the wire; ADR-0050 adds the account id as the public profile
address. Membership has no roles yet, so the page labels every listed user
as a member.

The site adds the history-mode route `/:org` before its catch-all redirect.
It loads the three resources in parallel and shows a not-found state when
any answers 404, so a missing organization is distinct from empty sections.
Repositories stay unlinked until a repository page exists.

## Consequences

- The organization page is anonymous like the repository listing; no
  session is required. Display names and avatars become public whenever a
  user belongs to an organization.
- Route `/:org` claims any single-segment path that is not a static route;
  unknown names now render the not-found state instead of redirecting home.
  Static routes (`/login`, `/account`, `/new`) and Worker-owned prefixes
  (`/api`, `/v1`, `/health`) keep precedence, so those names cannot serve as
  organization pages at their bare path.
- Pagination, organization descriptions, roles, and member management are
  out of scope. A future repository page adds the missing repository links.