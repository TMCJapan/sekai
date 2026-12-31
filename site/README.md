# sekai site

The site for sekai: a landing page plus `/login`, `/account`, `/new`,
`/organizations/new`, the public organization page at
`/<organization-name>`, its follower page at
`/organizations/<organization-name>/followers`, the public repository page
at `/<organization-name>/<repository-name>`, its commits page at
`/<organization-name>/<repository-name>/commits/<revision>`, its stargazers
page at `/<organization-name>/<repository-name>/stargazers`, the public user
page at `/users/<account-id>`, its following/follower lists at
`/users/<account-id>/following` and `/users/<account-id>/followers`, its
followed-organization list at
`/users/<account-id>/following/organizations`, and organization settings at
`/organizations/<organization-name>/settings`, built as a Vue 3
single-page app with [Vue Router](https://router.vuejs.org) and compiled by
[Vize](https://vizejs.dev) through
[`@vizejs/vite-plugin`](https://www.npmjs.com/package/@vizejs/vite-plugin).

## Requirements

- [Bun](https://bun.com) 1.4+ is used for development and the lockfile. The Vize
  plugin itself declares Node.js 22 or newer.
- The Rust toolchain pinned in `rust-toolchain.toml` with the
  `wasm32-unknown-unknown` target and `wasm-bindgen-cli` 0.2.130
  (`cargo install --locked wasm-bindgen-cli --version 0.2.130`) for the
  `@sekai/remote-client-browser` package. `bun run dev` and `bun run build`
  run `../crates/remote-client-browser/build-wasm.sh` first.

## Development

```sh
cd site
bun install
bun run dev
```

## Build

```sh
bun run build
bun run preview
bun run typecheck
```

The static output is written to `site/dist/`. The site ships no server code:
`/api/auth/*`, `/v1/organizations`, and `/v1/repos` are served by
`crates/remote-worker`.

Routes use HTML5 history mode and are defined in `src/router.ts`. The Worker
deployment resolves unknown paths to `index.html` via
`not_found_handling = "single-page-application"` in `wrangler.toml`. Vite
serves the fallback automatically in development and preview.

## Authentication

The header links to `/login`, which doubles as the registration page: the first
successful Discord or GitHub sign-in creates the account. `/account` lists the
linked identities and every browser session, and can revoke them individually.
Unlinked providers can be attached to the account from the same page.

`/organizations/new` creates an organization through
`POST /v1/organizations`; the creator becomes its first member. `/new` creates a
hosted repository through `POST /v1/repos`. Both pages require a signed-in
session and redirect anonymous visitors to `/login` before showing the form.
The repository form's organization field is a selector populated from
`GET /v1/organizations`, so only organizations the user belongs to are
offered.

`/<organization-name>/<repository-name>/commits/<revision>` is public and
shows the commit named by `<revision>` and every ancestor, newest first.
`<revision>` may be a full 64-digit commit hash, an abbreviated 4-63 digit
commit hash (shadowed by a ref of the same spelling), a branch name, a tag
name, or a qualified ref (`heads/main`, `tags/v1`, `refs/heads/main`),
optionally followed by one `~<n>` first-parent step. The
page first loads the repository's refs and normalizes the revision to one
commit hash; a name that matches both a branch and a tag is shown as an
ambiguity with links to the full refnames instead of silently choosing one,
and an unshadowed abbreviated hash is resolved against the history by the
server. The list requests at most the 500 most recent commits and uses
neutral "up to 500" wording at that display limit. The same parsing and
resolution live in `src/revisions.ts`, so the future
`/<organization-name>/<repository-name>/tree/<revision>/<path>` page can share
them. The refs and history reads go through the
`@sekai/remote-client-browser` JavaScript package, a wasm build of
`crates/remote-client-browser` implementing the shared `RemoteClient` trait
(ADR-0060).

`/<organization-name>` is public and needs no session. It loads the
organization's repository list from `GET /v1/repos?organization=<name>`,
its member list from `GET /v1/organizations/<name>/members`, and its
detail (name, follower count, and viewer follow state) from
`GET /v1/organizations/<name>`. Each repository row shows the active
snapshot's stored capacity from the listing's `sizeBytes`, formatted with
binary units. An unknown name shows a not-found state
instead of the empty sections. The public page labels every member the
same, links its follower count to `/organizations/<name>/followers`, and
gives signed-in visitors a settings link; any visitor can toggle a follow
(`POST` or `DELETE /v1/organizations/<name>/follow`, with an anonymous click
returning to `/login`).

`/organizations/<organization-name>/followers` lists the public accounts
following an organization from `GET /v1/organizations/<name>/followers`.
An unknown organization shows the not-found state; an organization without
followers shows an empty list.

`/organizations/<name>/settings` is the settings shell. Its general tab
shows the organization avatar with controls to upload or remove it (PNG,
JPEG, GIF, or WebP up to 2 MB; any member may change it), the immutable
organization name, and links to the public page and the repository form.
The avatar is stored by the worker as a D1 `BLOB` and displayed on the
public organization page. `/organizations/<name>/settings/members` lists every member
with the account id the remove control needs; any member can view the list
and search, add, or remove accounts. The worker enforces membership and
refuses to remove the last member.

`/<organization-name>/<repository-name>` is public too. It reads the
dedicated repository record (`GET /v1/repos/<organization>/<repository>`) and
shows its description, address, star count, per-dimension stored capacity of
the active snapshot, and a link back to the organization. The Storage panel
shows the total payload bytes and one formatted row per dimension (sorted
largest first, with known vanilla dimension names localized). Signed-in
visitors get a star toggle in the header: `POST` or
`DELETE .../star` flips one star per account and repository, and an anonymous
click returns to `/login` with the repository as `next`. The toggle ignores a
response that arrives after the visitor navigated to another repository, so a
late star cannot overwrite the newly loaded page. Each entry in the
organization's repository list links to this page.

`/<organization-name>/<repository-name>/stargazers` is public as well. It
reads `GET /v1/repos/<organization>/<repository>/stargazers`, which returns
the account ids, display names, and avatars of the accounts that starred the
repository. An unknown repository shows the not-found state; a repository
with no stars shows an empty list. The repository page's Details panel links
its star count to this page.

`/users/<account-id>` is public as well. It reads `GET /v1/users/<id>`, which
returns the account's display name, avatar, join date, follower/following
counts, the viewer's follow state, organization memberships, and starred
repositories in one response. An unknown or malformed id shows the
not-found state. Public organization member and stargazer listings now
include the account id, so their names link to the user page; the account
page links a signed-in visitor to their own public profile. The profile
shows the `<n> Following` and `<n> Followers` counts as links to the follow
lists; another account's profile also renders a follow toggle (`POST` or
`DELETE /v1/users/<id>/follow`) and an anonymous click returns to `/login`
with the profile as `next`.

`/users/<account-id>/following` and `/users/<account-id>/followers` show the
public follow lists read from `GET /v1/users/<id>/following` and
`GET /v1/users/<id>/followers`. The shared page also has an Organizations
tab at `/users/<account-id>/following/organizations` that reads
`GET /v1/users/<id>/following/organizations`. The tabs switch between the
lists and show their counts: account rows link to the account's profile,
while organization rows link to the organization page. An unknown account
shows the not-found state.

The API lives in `crates/remote-worker` (Rust, Cloudflare Workers + D1). The
browser only receives an opaque session cookie; the database stores its SHA-256
hash. See the worker README for the D1 schema, provider credentials, and
deployment steps.

Identities are linked with `/api/auth/<provider>/start?mode=link`; the callback
adds the identity to the current account instead of creating a new one, and
identities are never merged automatically by email.

### Origin layout

By default the site calls the API on its own origin:

- In development, `bun run dev` serves the site and Vite proxies `/api` and
  `/v1` to the worker on `http://127.0.0.1:8787`. The backend is not part of
  this directory: its local D1 database, Discord/GitHub credentials, and
  `wrangler dev` setup live in `crates/remote-worker/README.md`. Without the
  worker the pages render, but sign-in reports that the authentication server
  is unavailable.
- In production, route `/api/*` and `/v1/*` on the site's origin to the worker
  (for example with a Cloudflare Worker route). Cookies stay same-origin and no
  CORS setup is needed.
- If the worker runs on another origin, set `VITE_API_BASE=https://api.example`
  at build time, set `SITE_ORIGIN` on the worker, and configure
  `AUTH_COOKIE_SAMESITE` as described in the worker README. Third-party cookie
  blocking makes this the less reliable layout.

```sh
# site/.env.local, only for a split-origin deployment
VITE_API_BASE=https://api.example
```

For deployment, `crates/remote-worker` serves `site/dist` as Worker static
assets on the same origin as `/api/*` and `/v1/*`; its `[build]` step runs `bun run build`
first. See the worker README for the deploy steps.

## Checks

```sh
bun fmt
bun run typecheck
bunx vize lint src
bunx vize fmt --check src
```

`bun run typecheck` runs `tsrs` with the Vize content mapper enabled in
`tsconfig.json`, so both TypeScript modules and Vue SFCs are checked.

`bun fmt` rewrites files; CI fails when that produces a diff. Bun formats
everything except the SFCs (see `.prettierignore`), which Vize formats with the
Prettier preset from `vite.config.ts`. Run `bunx vize fmt --write src` to apply
the Vize formatter.

`bunx vize` loads `vite.config.ts` through Node.js 22.15 or newer, so it cannot
run with `bunx -b`.

## Layout

- `src/main.ts` — creates the app and installs the router
- `src/router.ts` — history-mode routes for the landing page, `/login`, `/account`, `/new`, `/organizations/new`, `/<organization-name>`, its follower page, `/<organization-name>/<repository-name>`, its commits and stargazers pages, `/users/<account-id>`, its follow lists and followed organizations, and organization settings
- `src/routes/` — one directory per page; each route is `<path>/index.vue`, and
  components used only by that page live beside it
  - `home/index.vue` — `/` (the landing page and its sections)
  - `login/index.vue` — `/login`
  - `account/index.vue` — `/account`
  - `new/index.vue` — `/new`
  - `new-organization/index.vue` — `/organizations/new`
  - `organization/index.vue` — `/<organization-name>`
  - `organization-followers/index.vue` — `/organizations/<organization-name>/followers`
  - `repository/index.vue` — `/<organization-name>/<repository-name>`
  - `repository-commits/index.vue` — `/<organization-name>/<repository-name>/commits/<revision>`
  - `repository-stargazers/index.vue` — `/<organization-name>/<repository-name>/stargazers`
  - `user/index.vue` — `/users/<account-id>`
  - `user-follows/index.vue` — `/users/<account-id>/following`, `/users/<account-id>/followers`, and `/users/<account-id>/following/organizations`
  - `organization-settings/index.vue` — `/organizations/<name>/settings`
    shell; `general.vue` and `members.vue` are its tab panels
- `src/App.vue` — app shell around the router view
- `src/components/` — shared header, footer, and provider marks
- `src/content.ts` — Japanese and English copy
- `src/world.ts` — deterministic 32 × 32 chunk map and demo commits
- `src/auth.ts` — session state and the authenticated account operations
- `src/organizations.ts` — organization listing, public detail and members,
  follower listing, follow toggle, settings members, member search,
  add/remove, and creation
- `src/repos.ts` — repository listing, detail resolution, creation, star
  toggles and stargazer listing, byte-size formatting, and client-side
  address validation
- `src/commits.ts` — ref and commit-history reads through the
  `@sekai/remote-client-browser` wasm package (`../crates/remote-client-browser/js`)
- `src/revisions.ts` — shared revision parsing and normalization to a commit
  hash for the commits and tree pages
- `src/users.ts` — public account profile reads, follow toggle, following/follower listings, and followed organizations
- `src/initials.ts` — shared display-name initial helper for avatar fallbacks
- `src/route-params.ts` — shared helper that coerces a route parameter to a string
- `src/api.ts` — API base URL, shared request helper, and OAuth start links
- `src/api-types.ts` — wire types mirroring the Rust DTOs
- `src/styles.css` — design tokens and shared primitives

Typography uses Noto Sans for Latin text and Noto Sans JP for Japanese, loaded
from Google Fonts. All page text, including commands and data labels, uses this
pair.

Vize is experimental. Check the [Vize documentation](https://vizejs.dev) for the
current compiler and plugin status before treating it as a production dependency.
