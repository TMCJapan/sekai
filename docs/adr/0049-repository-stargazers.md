# ADR-0049: Public repository stargazer listing

- Status: Accepted; the public stargazer listing now includes account ids
  ([ADR-0050](0050-user-profile-page.md))
- Date: 2026-12-11

## Context

ADR-0048 added one star per account and repository, but deliberately left
who starred private. The site now needs a GitHub-shaped stargazers page at
`/<organization>/<repository>/stargazers`, and the repository page's star
count cannot show the people behind it. The `repository_stars` table and
the `users` profiles already hold everything needed, so no schema change
is required.

## Decision

- `GET /v1/repos/:organization/:name/stargazers` answers a public JSON
  array of `{displayName, avatarUrl}`, ordered by display name and then
  account id. It mirrors the public organization member listing; provider
  details stay off the wire. (ADR-0050 later adds the public `userId`.)
- The handler resolves the repository by address first, so a missing
  repository is `404 repository_not_found` while an existing repository
  without stars is `200 []`.
- The site adds `/:org/:repo/stargazers`. The page reads the listing and
  renders either an empty state or the stargazers with their avatar (and an
  initial fallback), breadcrumbs back to the repository, and a link to the
  public repository page. The repository page's Details panel links its
  star count to the listing.
- The listing is a single array with no pagination or viewer-specific
  fields, matching the existing public organization listing. The endpoint
  stays anonymous because who starred a public repository is public.

## Consequences

- Star timestamps, activity feeds, and a "repositories this account
  starred" page remain out of scope; the reverse index and the existing
  rows leave room for them.
- The repository page gains a second read path for its star count, so the
  count and the listing can differ briefly while a star is being toggled;
  both remain authoritative per request.