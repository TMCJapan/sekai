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

`GET /health`, `GET /v1/repos`, and `POST /v1/repos` are implemented so
far. Creation validates the address and inserts it into the
`repositories` table idempotently, reporting `created: false` for an
address that already exists ([ADR-0042](../../docs/adr/0042-repo-create.md)).
Every repository carries an immutable UUID v7 `id` (stored as a
16-byte BLOB) that stays internal, so a future rename or transfer can
move the address without changing its identity. Listing reads the same
table in address order, optionally filtered by `?organization=`
([ADR-0043](../../docs/adr/0043-repo-list.md)).

`/api/auth` backs the static site's sign-in, account, and session pages
against the same `DB` database (`migrations/0002_auth.sql`):

| Method | Path                           | Purpose                                   |
| ------ | ------------------------------ | ----------------------------------------- |
| GET    | `/api/auth/session`            | Current user and linked identities        |
| POST   | `/api/auth/logout`             | Revoke this browser's session             |
| GET    | `/api/auth/sessions`           | Every session for the account             |
| POST   | `/api/auth/sessions`           | Mint an additional session token          |
| DELETE | `/api/auth/sessions/:id`       | Revoke one session                        |
| GET    | `/api/auth/:provider/start`    | Begin sign-in; `?mode=link` links instead |
| GET    | `/api/auth/:provider/callback` | OAuth callback                            |

`GET /api/auth/session` refreshes the cookie so its lifetime slides with
the stored 30-day expiry.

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
same decision as a CSRF check. See `.dev.vars.example` for the
split-deployment variables.

## Develop

Prerequisites: the `wasm32-unknown-unknown` target (pinned in the
workspace `rust-toolchain.toml`), [wrangler](https://developers.cloudflare.com/workers/wrangler/),
[Bun](https://bun.com) 1.4+, and `worker-build` (`cargo install worker-build`).

```sh
cd crates/remote-worker
wrangler d1 create sekai-remote     # once; paste the id into wrangler.toml
wrangler d1 migrations apply sekai-remote --local
cp .dev.vars.example .dev.vars      # Discord/GitHub client id/secret
wrangler dev    # builds the site + worker, serves on http://localhost:8787
curl http://localhost:8787/health   # {"status":"ok"}
curl -X POST http://localhost:8787/v1/repos \
  -H 'Content-Type: application/json' \
  -d '{"organization":"my-org","name":"my-project","description":"My new repository"}'
# 201 {"organization":"my-org","name":"my-project","description":"My new repository","created":true}
curl -X POST http://localhost:8787/v1/repos \
  -H 'Content-Type: application/json' \
  -d '{"organization":"my-org","name":"my-project"}'
# 201 {"organization":"my-org","name":"my-project","description":"My new repository","created":false}
curl 'http://localhost:8787/v1/repos?organization=my-org'
# 200 [{"organization":"my-org","name":"my-project","description":"My new repository"}]
curl http://localhost:8787/api/auth/session
# {"user":null,"identities":[]}
```

The same server also serves the site at `http://localhost:8787/`.

### Hosting the site

The `[assets]` block in `wrangler.toml` serves the Vite build
(`site/dist`) from this Worker. `run_worker_first` sends `/api/*`,
`/v1/*`, and `/health` through the Rust router; every other path is
served directly by the static-assets layer. Because the site and API
share an origin, leave `VITE_API_BASE` empty and no `APP_ORIGIN` /
`SITE_ORIGIN` is needed (the worker falls back to the request origin);
cookies stay first-party with the default `AUTH_COOKIE_SAMESITE=lax`.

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

The custom build needs Bun on `PATH`. In CI, install it before
`wrangler deploy` (for example with `oven-sh/setup-bun`).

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

## Notes

- The crate is a `cdylib` built by `worker-build` (see `[build]` in
  `wrangler.toml`); `build/` is generated output and git-ignored.
- Static assets are served by the platform, so a new top-level API prefix
  must be added to `assets.run_worker_first` or the router will not see it.
- `_headers` and `_redirects` from `site/public` apply to asset responses
  only; API responses carry the headers the Worker itself sets.
- Migrations in `migrations/` create the D1 tables and must be applied
  before serving; local and remote databases are tracked separately.
- The daily cron (`[triggers]`) reclaims expired sessions and flows. Test
  it locally with `wrangler dev --test-scheduled` and
  `curl http://localhost:8787/cdn-cgi/handler/scheduled`.
- The auth store's SQL is exercised against native SQLite (D1's engine) in
  `src/routes/auth/store.rs` tests, covering the sign-in batch, the
  owner-guarded link, single-use/provider-bound flow consumption, the
  pending-flow cap, and cleanup. The D1 JS bridge itself is verified by the
  wasm build and a `wrangler dev` round trip.
- `compatibility_date` is pinned to the newest date the local workerd
  supports; bump it together with wrangler upgrades.
- Release size tuning (`lto`, `codegen-units = 1`) is a workspace-wide
  profile decision, deferred until the API surface grows.