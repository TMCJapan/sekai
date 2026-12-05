# sekai site

The site for sekai: a landing page plus `/login` and `/account`, built as a
Vue 3 multi-page app compiled by [Vize](https://vizejs.dev) through
[`@vizejs/vite-plugin`](https://www.npmjs.com/package/@vizejs/vite-plugin).

## Requirements

- [Bun](https://bun.com) 1.4+ is used for development and the lockfile. The Vize
  plugin itself declares Node.js 22 or newer.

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

The static output is written to `site/dist/`. `base` is `./`, so the build can be
served from any path, including a GitHub Pages project site. The site ships no
server code: `/api/auth/*` is served by `crates/remote-worker`.

## Authentication

The header links to `/login`, which doubles as the registration page: the first
successful Discord or GitHub sign-in creates the account. `/account` lists the
linked identities and every browser session, and can revoke them individually.
Unlinked providers can be attached to the account from the same page.

The API lives in `crates/remote-worker` (Rust, Cloudflare Workers + D1). The
browser only receives an opaque session cookie; the database stores its SHA-256
hash. See the worker README for the D1 schema, provider credentials, and
deployment steps.

### Origin layout

By default the site calls `/api/auth/*` on its own origin:

- In development, Vite proxies `/api` to the worker on `http://127.0.0.1:8787`,
  so run `bun run dev` in `site/` and `wrangler dev` in `crates/remote-worker/`.
- In production, route `/api/*` on the site's origin to the worker (for example
  with a Cloudflare Worker route). Cookies stay same-origin and no CORS setup is
  needed.
- If the worker runs on another origin, set `VITE_API_BASE=https://api.example`
  at build time, set `SITE_ORIGIN` on the worker, and configure
  `AUTH_COOKIE_SAMESITE` as described in the worker README. Third-party cookie
  blocking makes this the less reliable layout.

```sh
# site/.env.local, only for a split-origin deployment
VITE_API_BASE=https://api.example
```

### Local setup

```sh
# terminal 1
cd crates/remote-worker
cp .dev.vars.example .dev.vars   # Discord/GitHub client id/secret
wrangler d1 migrations apply sekai-auth --local
wrangler dev                     # http://127.0.0.1:8787

# terminal 2
cd site
bun run dev                      # http://localhost:5173, /api proxied
```

Start a link flow by sending a signed-in browser to
`/api/auth/<provider>/start?mode=link`; the callback adds the identity to the
current account instead of creating a new one. Identities are never merged
automatically by email.

For deployment, `crates/remote-worker` serves `site/dist` as Worker static
assets on the same origin as `/api/*`; its `[build]` step runs `bun run build`
first. See the worker README for the deploy and local-development setup.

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

- `src/App.vue` — page composition and `/login` / `/account` routing
- `src/components/` — header, hero, world-map demo, workflow, install, auth, footer
- `src/content.ts` — Japanese and English copy
- `src/world.ts` — deterministic 32 × 32 chunk map and demo commits
- `src/auth.ts` — session state and the `/api/auth/*` client
- `src/api.ts` — API base URL and OAuth start links
- `src/api-types.ts` — wire types mirroring the Rust DTOs
- `src/styles.css` — design tokens and shared primitives

Typography uses Noto Sans for Latin text and Noto Sans JP for Japanese, loaded
from Google Fonts. All page text, including commands and data labels, uses this
pair.

Vize is experimental. Check the [Vize documentation](https://vizejs.dev) for the
current compiler and plugin status before treating it as a production dependency.
