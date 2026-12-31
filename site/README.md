# bashkit.sh

Homepage for [bashkit](https://github.com/everruns/bashkit). Astro static site,
hosted on Cloudflare Workers (Static Assets / Pages-style output) at
[https://bashkit.sh](https://bashkit.sh).

## Develop

```bash
pnpm install
pnpm run dev       # local dev server on :4321
```

## Build

```bash
pnpm run build     # emits ./dist
pnpm run preview   # serve dist/ via wrangler
```

`pnpm run build` regenerates `src/data/performance-timeline.json` from saved
benchmark and eval artifacts, and packs `skills/bashkit` for
`/.well-known/agent-skills/`, before Astro builds. The `/benches` page contract is
specified in `../knowledge/operations/performance-results.md`.

## Deploy

Deployment is intended to run from CI against the Cloudflare account that owns
the `bashkit.sh` zone. Manual deploy:

```bash
pnpm run deploy    # astro build && wrangler deploy
```

The worker is configured in `wrangler.jsonc`, here and in the repository root
(Cloudflare builds validate the root one). Keep both equal except for the paths.

## Structure

```
site/
├── astro.config.mjs       # static output + cloudflare adapter
├── wrangler.jsonc         # cloudflare worker config
├── src/
│   ├── layouts/           # BaseLayout (html shell, SEO), DocsLayout
│   ├── components/        # Nav, Footer
│   ├── pages/             # homepage, docs, builtins, benches, playground
│   └── styles/global.css  # design tokens
├── scripts/               # data for /benches, agent skill archive, checks of dist/
└── public/                # logos, headers, casts, robots.txt
```
