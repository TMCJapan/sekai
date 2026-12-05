# sekai site

The main landing page for sekai. It is a single Vue 3 page compiled by
[Vize](https://vizejs.dev) through [`@vizejs/vite-plugin`](https://www.npmjs.com/package/@vizejs/vite-plugin).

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
served from any path, including a GitHub Pages project site.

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

- `src/App.vue` — page composition
- `src/components/` — header, hero, world-map demo, workflow, install, footer
- `src/content.ts` — Japanese and English copy
- `src/world.ts` — deterministic 32 × 32 chunk map and demo commits
- `src/styles.css` — design tokens and shared primitives

Typography uses Noto Sans for Latin text and Noto Sans JP for Japanese, loaded
from Google Fonts. All page text, including commands and data labels, uses this
pair.

Vize is experimental. Check the [Vize documentation](https://vizejs.dev) for the
current compiler and plugin status before treating it as a production dependency.
