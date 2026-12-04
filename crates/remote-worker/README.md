# sekai-remote-worker

Cloudflare Workers host for the sekai remote sync HTTP API
([ADR-0041](../../docs/adr/0041-remote-sync-http-api.md)).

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

`/api/auth` backs the static site's account pages against the same `DB`
database (`migrations/0002_auth.sql`):

- `GET /api/auth/session` reports the signed-in account and its provider
  identities, or an anonymous body; it refreshes the session cookie so
  its lifetime slides with the stored 30-day expiry.
- `GET /api/auth/sessions` lists the account's live browser sessions.
- `DELETE /api/auth/sessions/:id` revokes one of them.
- `POST /api/auth/logout` revokes the cookie's own session and clears it.

The browser only ever holds an opaque cookie token (`__Host-` prefixed,
`HttpOnly`, `Secure` on HTTPS); D1 stores its SHA-256 hash. The fetch
entry point is the CORS boundary: it resolves one origin allow-list (the
request origin plus `APP_ORIGIN` and `SITE_ORIGIN`), answers credentialed
preflights, and passes the resolved origin to handlers as router data, so
the state-changing endpoints enforce the same decision as a CSRF check.
See `.dev.vars.example` for the split-deployment variables.

## Develop

Prerequisites: the `wasm32-unknown-unknown` target (pinned in the
workspace `rust-toolchain.toml`), [wrangler](https://developers.cloudflare.com/workers/wrangler/),
and `worker-build` (`cargo install worker-build`).

```sh
cd crates/remote-worker
wrangler d1 create sekai-remote     # once; paste the id into wrangler.toml
wrangler d1 migrations apply sekai-remote --local
wrangler dev    # builds via worker-build, serves on http://localhost:8787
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
```

## Deploy

```sh
wrangler d1 create sekai-remote     # first deploy only; id goes in wrangler.toml
wrangler d1 migrations apply sekai-remote --remote
wrangler deploy
```

## Notes

- The crate is a `cdylib` built by `worker-build` (see `[build]` in
  `wrangler.toml`); `build/` is generated output and git-ignored.
- Migrations in `migrations/` create the D1 tables and must be applied
  before serving; local and remote databases are tracked separately.
- `compatibility_date` is pinned to the newest date the local workerd
  supports; bump it together with wrangler upgrades.
- Release size tuning (`lto`, `codegen-units = 1`) is a workspace-wide
  profile decision, deferred until the API surface grows.
