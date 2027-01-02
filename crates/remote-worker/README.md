# sekai-remote-worker

Cloudflare Workers host for the sekai remote sync HTTP API
([ADR-0041](../../docs/adr/0041-remote-sync-http-api.md)) and for the static
site and its account API.

This is the edge deployment of the API, separate from the self-hosted
`sekai serve`: it compiles to `wasm32-unknown-unknown` with
[workers-rs](https://github.com/cloudflare/workers-rs) and runs on the
Workers runtime - no tokio, no filesystem. Repository records live in the
D1 registry bound as `DB` ([ADR-0044](../../docs/adr/0044-d1-repository-registry.md));
the pure crates (`util`, `anvil`, `core`, `storage`) already lint clean
for wasm, so the wire codec and verification rules can be shared with
the native `remote` crate.

`GET /health`, `/v1/organizations`, `GET /v1/repos`, `POST /v1/repos`,
repository detail, repository stars, the public stargazer listing, the refs
and commit-history reads, the public user profile, and the sync endpoints
(`info/refs`, `fetch`, and `push`) are implemented so far. Push requires a
signed-in member of the repository's owning organization. An
organization owns a namespace and records its members:
`POST /v1/organizations` creates an organization
and adds the signed-in user as a member in one batch, and
`GET /v1/organizations` lists only the organizations that user belongs to.
The public organization page reads `GET /v1/organizations/:name` for
existence, its versioned `avatarUrl`, follower count, and the viewer's follow
state, and `GET /v1/organizations/:name/members` for member profiles; the
member listing stays public and the detail response is viewer-private when a
session is sent. Any member can upload, replace, or remove the organization's
avatar: the image is sent as a raw blob, stored in D1 as a `BLOB` up to
2 MiB, and served publicly with its media type
([ADR-0056](../../docs/adr/0056-organization-avatars.md)). Members can read
the settings member list and search, add, or remove accounts; the last
member cannot be removed. Signed-in users can follow an organization once
(`POST`/`DELETE /v1/organizations/:name/follow`), and the public
`GET /v1/organizations/:name/followers` listing reads the same
one-directional relationship ([ADR-0057](../../docs/adr/0057-organization-follows.md),
`migrations/0011_organization_follows.sql`).
Every organization carries an immutable UUID v7 `id` (stored as a 16-byte
BLOB); its unique name is what the wire uses. The repository registry keys
`organization` on that id, so `POST /v1/repos` resolves the address name to
the owning organization and requires the caller to be a member. Creation
validates the address and inserts it idempotently, reporting
`created: false` for an address that already exists
([ADR-0042](../../docs/adr/0042-repo-create.md),
[ADR-0045](../../docs/adr/0045-organization-membership.md)).
Every repository carries its own immutable UUID v7 `id` (stored as a
16-byte BLOB) that stays internal, so a future rename or transfer can
move the address without changing its identity. Listing joins the
organization name back in and reads the registry in address order,
optionally filtered by `?organization=`
([ADR-0043](../../docs/adr/0043-repo-list.md)). Repository detail adds
the public star count and, for a signed-in viewer, whether they starred
it; `POST`/`DELETE .../star` toggles one star per account and repository,
idempotently and with the database primary key as the uniqueness rule
([ADR-0048](../../docs/adr/0048-repository-stars.md),
`migrations/0005_repository_stars.sql`). The public stargazer listing
reads the account ids, display names, and avatars behind those stars, in
display-name order ([ADR-0049](../../docs/adr/0049-repository-stargazers.md)).
The public organization member listing carries the same public account id,
which is the profile address.
`GET .../refs` advertises each branch and tag with its full refname and
commit hash. `GET .../commits?ref=<revision>` returns the target commit and
its ancestors, newest first, with an optional `limit` (default 100, maximum
500). The revision rules match the local CLI: a 64-digit hex string is always
a commit ID, a 4-63 digit hex string is an abbreviated commit ID (a matching
ref shadows it, otherwise it must name one commit or return
`409 ambiguous_commit`), refs may be short (`main`, `v1`) or qualified
(`heads/main`, `tags/v1`, `refs/heads/main`), and one `~<n>` step follows
first parents. Served commits (including abbreviated matches) are gated on
reachability from the repository's own refs (ADR-0050), so another fork's
unreachable commits are not exposed through the shared history. A name
matching both a branch and a tag is `409 ambiguous_ref` instead of a silent
branch-or-tag choice; an unknown or unreachable ref/commit is `404`, an
out-of-range `limit` is `422 invalid_limit`, and malformed revision syntax
is `422`. The site's commit history page reads these two history endpoints
through the wasm `sekai-remote-client-browser` package (ADR-0060).
`GET /v1/users/:id` answers the account's display name, avatar, join date,
follower/following counts, followed-organization count, the viewer's follow
state, organization memberships, and starred repositories in one response
([ADR-0050](../../docs/adr/0050-user-profile-page.md)). Signed-in users can
follow an account once (`POST`/`DELETE /v1/users/:id/follow`), and the
public following/follower listings read the same relationship
([ADR-0054](../../docs/adr/0054-user-follows.md),
`migrations/0008_user_follows.sql`). The public
`GET /v1/users/:id/following/organizations` listing returns the
organizations the account follows; the shared follow page's Organizations
tab reads it.

`/api/auth` backs the static site's sign-in, account, and session pages
against the same `DB` database (`migrations/0002_auth.sql`):

| Method | Path                           | Purpose                                   |
| ------ | ------------------------------ | ----------------------------------------- |
| GET    | `/api/auth/session`            | Current user and linked identities        |
| POST   | `/api/auth/logout`             | Revoke this browser's session             |
| GET    | `/api/auth/sessions`           | Sessions signed in to the account         |
| DELETE | `/api/auth/sessions/:id`       | Revoke one session (including this one)   |
| GET    | `/api/auth/:provider/start`    | Begin sign-in; `?mode=link` links instead |
| GET    | `/api/auth/:provider/callback` | OAuth callback                            |

Organization and repository writes use the signed-in session cookie, and so
do the settings reads; the organization detail and public member listing are
anonymous:

| Method | Path                  | Purpose                                             |
| ------ | --------------------- | --------------------------------------------------- |
| GET    | `/v1/organizations`   | Organizations the signed-in user belongs to         |
| POST   | `/v1/organizations`   | Create an organization and its creator membership   |
| GET    | `/v1/organizations/:name` | Public organization detail with follower count and viewer follow state |
| GET    | `/v1/organizations/:name/members` | Public member profiles with account ids |
| GET    | `/v1/organizations/:name/followers` | Public follower profiles with account ids |
| POST   | `/v1/organizations/:name/follow` | Follow the organization (signed in, idempotent) |
| DELETE | `/v1/organizations/:name/follow` | Unfollow the organization (signed in, idempotent) |
| GET    | `/v1/organizations/:name/settings/members` | Members with account ids (members)  |
| GET    | `/v1/organizations/:name/settings/members/search` | Non-member account search (members) |
| POST   | `/v1/organizations/:name/members` | Add a member (members)                    |
| DELETE | `/v1/organizations/:name/members/:userId` | Remove a member (members)         |
| GET    | `/v1/organizations/:name/avatar` | Public avatar image (`BLOB`, versioned URL) |
| POST   | `/v1/organizations/:name/avatar` | Upload/replace avatar, raw image body ≤ 2 MiB (members) |
| DELETE | `/v1/organizations/:name/avatar` | Remove the avatar (members)             |
| GET    | `/v1/repos`           | Public repository listing (`?organization=<name>`) with per-repository `sizeBytes` |
| POST   | `/v1/repos`           | Create a repository in an organization the user belongs to |
| GET    | `/v1/repos/:organization/:name` | Public detail plus the viewer's star state and active snapshot dimension storage |
| GET    | `/v1/repos/:organization/:name/refs` | Branches and tags with their commit hashes |
| GET    | `/v1/repos/:organization/:name/commits` | History of `?ref=<revision>`, newest first (`?limit=`) |
| GET    | `/v1/repos/:organization/:name/stargazers` | Public stargazer profiles with account ids |
| POST   | `/v1/repos/:organization/:name/star` | Star the repository (signed in, idempotent) |
| DELETE | `/v1/repos/:organization/:name/star` | Unstar the repository (signed in, idempotent) |
| GET    | `/v1/repos/:organization/:name/info/refs` | Advertise the repository's refs (sync entry point) |
| POST   | `/v1/repos/:organization/:name/fetch` | Stream the wanted object closure minus what the client has |
| POST   | `/v1/repos/:organization/:name/push` | Verify objects and apply compare-and-swap ref commands (signed in, organization member) |
| GET    | `/v1/admin/users`     | Accounts and their roles (admin only, `?limit=&offset=`, default 50 / max 200; `total` only on the first page) |
| GET    | `/v1/users/:id`       | Public profile, follow counts, viewer state, organizations, and starred repositories |
| GET    | `/v1/users/:id/following` | Public accounts the user follows              |
| GET    | `/v1/users/:id/following/organizations` | Public organizations the user follows |
| GET    | `/v1/users/:id/followers` | Public accounts following the user            |
| POST   | `/v1/users/:id/follow` | Follow the account (signed in, idempotent)         |
| DELETE | `/v1/users/:id/follow` | Unfollow the account (signed in, idempotent)       |

`GET /api/auth/session` refreshes the cookie so its lifetime slides with
the stored 30-day expiry.

`/api/auth/device/*` implements the device authorization flow behind
`sekai auth login` (`migrations/0004_device_auth.sql`, RFC 8628 shape):

| Method | Path                     | Purpose                                        |
| ------ | ------------------------ | ---------------------------------------------- |
| POST   | `/api/auth/device/start` | CLI starts a flow; returns the codes and URLs  |
| POST   | `/api/auth/device/approve` | Signed-in browser approves a user code       |
| POST   | `/api/auth/device/token` | CLI polls; an approved flow yields one session |

The CLI holds the secret `device_code` (D1 stores only its SHA-256 hash)
and shows the short `user_code`; the browser opens `/device?user_code=...`,
signs in if needed, and approves explicitly. Approval binds the flow to the
approving account (a foreign account cannot steal an approved flow, and a
repeat approval by the same account is idempotent). The token endpoint
consumes the flow single-use and mints one ordinary session row, so a CLI
sign-in appears on the account page as a `sekai CLI` device and can be
revoked there like any browser session. Pending flows expire after 10
minutes; `authorization_pending`, `expired_token`, and `not_found` follow
RFC 8628. `start` is unauthenticated, so the same pending-flow cap and edge
rate-limiting advice as the OAuth start apply.

The OAuth `start` accepts an optional `?next=<site-relative path>` (login
mode only): the callback redirects there instead of `/account` after
sign-in, which is how the device page survives the provider round trip.
Only single-leading-slash paths are honored; anything else falls back to
`/account`, so the parameter can never redirect off-site.

The browser only ever holds opaque cookie tokens (`__Host-` prefixed,
`HttpOnly`, `Secure` on HTTPS); D1 stores the session token's SHA-256 hash.
The OAuth flow uses `state` plus PKCE (S256) and is **server-side**: `auth_flows`
stores the hash of `state` together with the PKCE verifier, redirect URI, mode,
optional link target, and a 10-minute expiry. The callback consumes the row
single-use (`DELETE ... RETURNING`) and checks the provider, so a flow cannot be
replayed or redeemed at another provider's callback, and the browser can neither
forge nor extend it. Provider access tokens are never persisted. Sign-in
resolves the account in one atomic batch (a conditional user insert plus an
identity upsert), and linking uses an owner-guarded upsert that refuses an
identity owned by another user rather than merging accounts. The schema keeps
credentials separate from the account: `users` own `identities` and
`sessions`, so one user can link several providers and sign in from several
devices. Each login creates an independent session that can be revoked
individually, and identities are never merged automatically by email. To add
a provider, add a `Provider` variant and a submodule under
`src/routes/auth/provider/`; the callback, linking, conflict handling, and
session management are shared, and each provider keeps its access token
internal.

`start` is unauthenticated, so a pending-flow cap bounds `auth_flows`
between cleanups; rate-limit `/api/auth/:provider/start` at the edge (e.g.
Cloudflare rate limiting rules) to blunt abuse. Expired sessions and flows
are reclaimed opportunistically on start/callback and by a daily cron
(`[triggers]` in `wrangler.toml`).

Cookie policy: `AUTH_COOKIE_SAMESITE` defaults to `lax`. `strict` hardens
the state-changing endpoints, but a link flow's callback is a cross-site
navigation that would withhold a `Strict` session cookie, so the worker
temporarily relaxes the session cookie to `Lax` for the link round trip and
restores the configured policy at the callback. `none` is for cross-site
split deployments and requires HTTPS; browsers may still block third-party
cookies (Safari ITP, Chrome), so prefer same-site subdomains where possible.

The fetch entry point is the CORS boundary: it resolves one origin
allow-list (the request origin plus `APP_ORIGIN` and `SITE_ORIGIN`),
answers credentialed preflights, and passes the resolved origin to
handlers as router data, so the state-changing endpoints enforce the
same decision as a CSRF check. A cookie-authenticated write must carry
an allowed `Origin` (`403 invalid_origin` otherwise); an explicit
`Authorization: Bearer` header is exempt because it is not an ambient
credential - a cross-site form cannot set it, and a cross-site fetch
that does triggers a preflight the boundary already gates - so the CLI
works without an `Origin`. The `/v1` writes (repository create/star, push,
and organization create/members) share this one check (`origin::csrf_allows`).
See `.dev.vars.example` for the split-deployment variables.

## Develop

Prerequisites: the `wasm32-unknown-unknown` target (pinned in the
workspace `rust-toolchain.toml`), [wrangler](https://developers.cloudflare.com/workers/wrangler/)
4.136.3 or newer (the config uses its Worker Previews features),
[Bun](https://bun.com) 1.4+, and `worker-build`
(`cargo install --locked worker-build@0.9.0`).

```sh
cd crates/remote-worker
wrangler d1 create sekai-remote     # once; paste the id into wrangler.toml
wrangler d1 migrations apply sekai-remote --local
cp .dev.vars.example .dev.vars      # Discord/GitHub client id/secret
wrangler dev    # builds the site + worker, serves on http://localhost:8787
curl http://localhost:8787/health   # {"status":"ok"}
# Sign in at http://localhost:8787/login, then export the session cookie as
# cookies.txt; organization and repository creation both require it. A
# cookie-authenticated write also sends an allowed Origin (the CSRF check);
# bearer clients are exempt.
curl -b cookies.txt -X POST http://localhost:8787/v1/organizations \
  -H 'Content-Type: application/json' \
  -H 'Origin: http://localhost:8787' \
  -d '{"name":"my-org"}'
# 201 {"name":"my-org","created":true}
curl -b cookies.txt -X POST http://localhost:8787/v1/repos \
  -H 'Content-Type: application/json' \
  -H 'Origin: http://localhost:8787' \
  -d '{"organization":"my-org","name":"my-project","description":"My new repository"}'
# 201 {"organization":"my-org","name":"my-project","description":"My new repository","created":true}
curl -b cookies.txt -X POST http://localhost:8787/v1/repos \
  -H 'Content-Type: application/json' \
  -H 'Origin: http://localhost:8787' \
  -d '{"organization":"my-org","name":"my-project"}'
# 201 {"organization":"my-org","name":"my-project","description":"My new repository","created":false}
curl 'http://localhost:8787/v1/repos?organization=my-org'
# 200 [{"organization":"my-org","name":"my-project","description":"My new repository","sizeBytes":0}]
curl http://localhost:8787/v1/repos/my-org/my-project
# 200 {"organization":"my-org","name":"my-project","description":"My new repository","starCount":0,"starred":false,"dimensions":[]}
curl http://localhost:8787/v1/repos/my-org/my-project/refs
# 200 [{"name":"refs/heads/main","commit":"...","createdAtMs":1700000000000}]
curl 'http://localhost:8787/v1/repos/my-org/my-project/commits?ref=main&limit=50'
# 200 [{"id":"...","createdAtMs":1700000000000}]
curl http://localhost:8787/v1/repos/my-org/my-project/stargazers
# 200 []
curl -b cookies.txt -X POST http://localhost:8787/v1/repos/my-org/my-project/star \
  -H 'Origin: http://localhost:8787'
# 200 {"starred":true,"starCount":1}
curl -b cookies.txt -X DELETE http://localhost:8787/v1/repos/my-org/my-project/star \
  -H 'Origin: http://localhost:8787'
# 200 {"starred":false,"starCount":0}
curl http://localhost:8787/v1/organizations/my-org
# 200 {"name":"my-org","avatarUrl":null}
curl http://localhost:8787/v1/organizations/my-org/members
# 200 [{"displayName":"...","avatarUrl":"..."}]
curl -b cookies.txt -X POST http://localhost:8787/v1/organizations/my-org/avatar \
  -H 'Content-Type: image/png' \
  -H 'Origin: http://localhost:8787' \
  --data-binary @avatar.png
# 200 {"name":"my-org","avatarUrl":"http://localhost:8787/v1/organizations/my-org/avatar?v=..."}
curl http://localhost:8787/api/auth/session
# {"user":null,"identities":[]}
curl -X POST http://localhost:8787/api/auth/device/start \
  -H 'Content-Type: application/json' \
  -d '{"client":"sekai-cli/0.1.0 (Linux)"}'
# 200 {"deviceCode":"...","userCode":"BCDF-GHJK","verificationUri":"http://localhost:8787/device",...}
```

The same server also serves the site at `http://localhost:8787/`.

### Hosting the site

The `[assets]` block in `wrangler.toml` serves the Vite build
(`site/dist`) from this Worker. `run_worker_first` sends `/api/*`,
`/v1/*`, and `/health` through the Rust router; every other path is
served directly by the static-assets layer. Because the site is a
history-mode SPA, `not_found_handling = "single-page-application"` makes
routes such as `/login` and `/account` resolve to the single
`index.html`. The site and API share an origin, so leave `VITE_API_BASE`
empty and no `APP_ORIGIN` / `SITE_ORIGIN` is needed (the worker falls
back to the request origin); cookies stay first-party with the default
`AUTH_COOKIE_SAMESITE=lax`.

The `[build]` command runs `bun install --frozen-lockfile && bun run
build` in `site/` before `worker-build`, so `wrangler dev` and `wrangler
deploy` always package the current site. `site/dist` stays git-ignored.

For UI hot reload, run Vite separately (`bun run dev` in `site/`) and
keep `wrangler dev` on 8787; the site's dev server proxies `/api` to the
worker. `.dev.vars.example` pins `APP_ORIGIN`/`SITE_ORIGIN` to the Vite
origin (`http://localhost:5173`) for that setup; register
`http://localhost:5173/api/auth/discord/callback` as an additional
Discord redirect URL and `http://localhost:5173/api/auth/github/callback`
as an additional GitHub callback URL for local testing. For a
same-origin local run of the built site on 8787, leave both unset (or set
both to `http://localhost:8787`) and register the 8787 callbacks instead.

## Deploy

```sh
wrangler d1 create sekai-remote     # first deploy only; id goes in wrangler.toml
wrangler d1 migrations apply sekai-remote --remote
wrangler secret put DISCORD_CLIENT_ID
wrangler secret put DISCORD_CLIENT_SECRET
wrangler secret put GITHUB_CLIENT_ID
wrangler secret put GITHUB_CLIENT_SECRET
wrangler deploy                     # builds site/dist and the worker
```

The custom build needs Bun on `PATH`; the release and preview build workflows
install it with `oven-sh/setup-bun` before building.

`wrangler deploy` serves the site at `/` and the API on the same origin.
Register `https://<origin>/api/auth/discord/callback` in the Discord
developer portal and `https://<origin>/api/auth/github/callback` in the
GitHub OAuth app settings, where `<origin>` is `APP_ORIGIN` when set and
the request origin otherwise (the Worker's custom domain or `workers.dev`
hostname).

For a split origin, set `APP_ORIGIN` to the worker's public origin,
`SITE_ORIGIN` to the static site's origin, build the site with
`VITE_API_BASE=<worker origin>`, and set `AUTH_COOKIE_SAMESITE=none`
only when the two origins are different sites. Same-site subdomains keep
`lax` and avoid third-party cookie blocking, so they are the more
reliable split.

### From CI

Stable `v*` tags (no `-rc` suffix) deploy from `.github/workflows/release.yaml`
after the release gate. Opening a pull request with the `preview` label,
adding the label, or pushing to a labeled PR deploys a Worker Preview built by
`.github/workflows/remote-worker.yaml` and deployed by
`.github/workflows/remote-worker-deploy.yaml`: each is named `pr-<number>`,
serves on its own `workers.dev` URL, and is deleted when the label is removed
or the PR closes (cleanup is best-effort; the Preview limit reaps stale
entries). Every deploy updates the sticky PR comment with the deployed commit.
Previews bind the separate `sekai-remote-preview` database
(`previews` in `wrangler.toml`), so preview traffic never reads or writes
production data. That database is shared by every preview, so a migration
from one PR is visible to the others. CI applies pending migrations before
deploying in both cases.

Fork PRs are supported. The `pull_request` workflow builds the worker without
secrets and uploads it; a separate `workflow_run` workflow
(`.github/workflows/remote-worker-deploy.yaml`) then deploys that artifact with
the Cloudflare token from the default branch and a trusted
`wrangler.preview-ci.jsonc`. The privileged job never checks out pull request
code or executes its build scripts; it only uploads the artifact built by the
unprivileged run, so a fork cannot reach the token. Because that config comes
from the default branch, a PR that adds a binding or changes the assets/API
config needs the corresponding `wrangler.preview-ci.jsonc` change on `main`
before the preview can use it. The first run from a new contributor may wait
for a maintainer to approve the workflow run. Dependabot PRs are skipped. The deploy
workflow only takes effect once it is on `main`, because `workflow_run` always
loads the file from the default branch. Preview URLs are public by default; use
Cloudflare Access or a custom domain policy if they should not be reachable by
URL.

One-time setup:

1. Create a `preview` label in the repository (for example
   `gh label create preview`); adding it to a PR is the deploy trigger.

2. Create both D1 databases, then put the production id in the top-level
   `d1_databases` binding and the preview id in the `previews` binding
   (`wrangler.toml`), `wrangler.preview-migrations.jsonc`, and
   `wrangler.preview-ci.jsonc`:

   ```sh
   wrangler d1 create sekai-remote
   wrangler d1 create sekai-remote-preview
   ```

3. Create a Cloudflare API token with **Workers Scripts:Edit** and
   **D1:Edit**, then add it with the account id as the repository secrets
   `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID`. Create a `production`
   environment under **Settings -> Environments** if you want required
   reviewers or environment-scoped secrets there; previews read the repository
   secrets in the privileged deploy workflow, so keep the token at repository
   level (or duplicate it there). If the environment restricts deployment
   branches or tags, allow `v*` tags or releases cannot deploy.

4. Set the production worker secrets once; deploys preserve them:

   ```sh
   wrangler secret put DISCORD_CLIENT_ID
   wrangler secret put DISCORD_CLIENT_SECRET
   wrangler secret put GITHUB_CLIENT_ID
   wrangler secret put GITHUB_CLIENT_SECRET
   ```

5. Previews do not inherit worker secrets. To test sign-in there, seed the
   Preview base configuration and register that preview's callback origin
   (each preview has a different origin, so a dedicated preview OAuth app is
   simplest):

   ```sh
   wrangler preview base-config secret put DISCORD_CLIENT_ID
   wrangler preview base-config secret put DISCORD_CLIENT_SECRET
   wrangler preview base-config secret put GITHUB_CLIENT_ID
   wrangler preview base-config secret put GITHUB_CLIENT_SECRET
   ```

   The base configuration only applies to previews created afterwards. Every
   preview, including fork PRs, can read these secrets, so use a dedicated
   preview OAuth app and never reuse production credentials. Keep production
   bindings out of the Preview base configuration for the same reason. The
   unauthenticated API (`/health`, `GET /v1/repos`) works without secrets.

## Notes

- The crate is a `cdylib` built by `worker-build` (see `[build]` in
  `wrangler.toml`); `build/` is generated output and git-ignored.
- Static assets are served by the platform, so a new top-level API prefix
  must be added to `assets.run_worker_first` (and to
  `wrangler.preview-ci.jsonc` for previews) or the router will not see it.
- `_headers` from `site/public` applies to asset responses only; API
  responses carry the headers the Worker itself sets.
- Worker Previews require Wrangler 4.136.3 or newer. `wrangler preview` reads
  the `previews` block, while `wrangler d1 migrations apply` only reads
  top-level bindings; `wrangler.preview-migrations.jsonc` bridges the two for
  manual use.
- `wrangler.preview-ci.jsonc` is the trusted config for the CI deploy job. It
  has no `[build]` command and sets `no_bundle`, so the job uploads the
  artifact built by the pull request workflow without running any PR code.
- Migrations in `migrations/` create the D1 tables and must be applied
  before serving; local and remote databases are tracked separately.
  `0001_repositories.sql` defines organizations, histories, and
  repositories, `0002_auth.sql` adds accounts,
  `0003_organization_members.sql` joins the two,
  `0004_device_auth.sql` adds the CLI device flow,
  `0005_repository_stars.sql` adds stars, `0006_commits.sql` adds the
  content-addressed commit graph with its root tree and commit root hash
  anchor, `0007_refs.sql` adds per-repository
  refs, `0008_user_follows.sql` adds directed account follows,
  `0009_entity_metadata.sql` adds the trigger-maintained `user_metadata`,
  `organization_metadata`, and `repository_metadata` tables that back
  follow, star, and organization aggregate counts (ADR-0055),
  `0010_organization_avatars.sql` adds avatar image BLOBs (ADR-0056),
  `0011_organization_follows.sql` adds directed account-to-organization
  follows plus their metadata columns (ADR-0057),
  `0012_objects.sql` adds the history-scoped dim/region snapshot-tree and
  blob tables, `0013_dimension_sizes.sql` caches per-region and
  per-dimension payload sizes for the repository page (ADR-0058), and
  `0014_user_roles.sql` adds account roles (`user_roles`). The admin page
  at `/admin` reads the paginated `GET /v1/admin/users` listing and is
  available only to accounts whose `user_roles` row has `role = 'admin'`
  (ADR-0060). A
  repository is born into a `histories` namespace; a fork shares
  its source's history so the network stores each commit once, while
  unrelated repositories stay isolated (ADR-0050). The schema is
  pre-release: databases that applied an older migration version must be
  recreated instead of upgraded in place.
- The daily cron (`[triggers]`) reclaims expired sessions and flows. Test
  it locally with `wrangler dev --test-scheduled` and
  `curl http://localhost:8787/cdn-cgi/handler/scheduled`.
- The auth store's SQL is exercised against native SQLite (D1's engine) in
  `src/routes/auth/store.rs` tests, covering the sign-in batch, the
  owner-guarded link, single-use/provider-bound flow consumption,
  pending-flow caps, device-flow approval and single-use token consumption,
  role reads, and cleanup. The organization/repository/user/admin SQL has its
  own SQLite tests in `src/routes/organizations.rs`, `src/routes/repos.rs`,
  `src/routes/users.rs`, and `src/routes/admin.rs`, the metadata
  backfill/triggers are tested in
  `src/routes/metadata.rs`, and the commit-graph schema (shared histories,
  fork isolation, and the cascade rules) is tested in
  `src/routes/commits.rs`, and the dimension-size cache/legacy fallback is
  tested in `src/routes/dimension_sizes.rs`. The D1 JS bridge
  itself is verified by the wasm build and a `wrangler dev` round trip.
- `compatibility_date` is pinned to the newest date the local workerd
  supports; bump it together with wrangler upgrades.
- Release size tuning (`lto`, `codegen-units = 1`) is a workspace-wide
  profile decision, deferred until the API surface grows.