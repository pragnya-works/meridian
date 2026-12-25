# Meridian landing page

The landing page uses Vite, React, TypeScript, and Tailwind CSS. From the repository root, with Node 22.12 or newer:

```sh
cd web
pnpm install --frozen-lockfile
pnpm run dev
```

Run `pnpm run build` to type-check, bundle, and prerender the site. `pnpm run preview` serves the static build locally. The hero film and feature demos are illustrations, not real agent runs.

The hero film lives in `src/components/product-film.tsx`, and its storyboard is in `src/components/film-script.ts`. Every frame is a function of the film time, so the film loops, pauses and jumps to a chapter like a video. The prerendered page and reduced-motion visitors see each chapter's poster frame instead of the animation.

The social card at `public/og.jpg` uses the built site's film styles and a static workspace scene on the Dawn background. Regenerate it on macOS with Avenir Next Demi Bold and Hoefler Text (regular and italic) installed: run `pnpm run build && pnpm run og`, then rebuild. The site serves the checked-in JPEG and does not need those fonts. The same script renders `public/apple-touch-icon.png` from `assets/meridian-touch-icon.svg`, which `design/brand/generate.py` writes.

Page titles, descriptions, canonical URLs, social tags and JSON-LD live in `src/seo.ts`. The build injects that head, and `src/site.tsx` applies the same values during in-place navigation. The same module writes `sitemap.xml`, `robots.txt` and `llms.txt`.

Both pages follow the system light or dark scheme, with or without JavaScript. Colors in `styles.css` are written as `light-dark(light, dark)`, so a new color needs both values. The header toggle saves a choice in `localStorage` only while it differs from the system, and `src/color-scheme.ts` injects a head script that applies the saved choice before first paint.

The landing page and the public setup guide at `/setup/` are prerendered as static HTML. With JavaScript, links between them navigate in place. The guide loads separately from the landing page's demos.

### Deploying to Cloudflare Workers

Connect the Git repository to the `meridian` Worker. Set the production branch to `main`, root directory to `web`, build command to `pnpm run build`, and deploy command to `pnpm exec wrangler deploy`. The checked-in `wrangler.jsonc` uploads the prerendered `dist` and routes `/download/macos` to the Worker. `/setup` redirects to `/setup/`. An unknown path returns `404.html` with status 404. Do not enable Wrangler's automatic Vite setup: it changes the output of the Node prerender build. With another root directory or no build command, Wrangler uploads the sources as a static site without the Worker, and the app's update check and the downloads answer 404.

Under **Settings → Build → Build watch paths**, set the include path to `web/*` and the exclude path to `web/README.md`. This setting lives in Cloudflare, not in the repository. Without it, every push to `main` rebuilds and redeploys the site, including commits that only touch the desktop app.

The Worker serves downloads from the `meridian-downloads` R2 bucket bound as `DOWNLOADS`. Create it once with `pnpm exec wrangler r2 bucket create meridian-downloads` before the first deploy. The ci workflow uploads each verified DMG there and updates `macos/latest.json` (see [macOS packaging](../docs/macos-packaging.md)). `/download/macos` reads that pointer on every request and redirects to an immutable `/download/macos/<tag>/Meridian-macOS-universal.dmg`, which supports ranges and revalidation. A new release is live as soon as the publish job finishes, with no site rebuild, no GitHub token and no GitHub API rate limit. If the pointer is missing, the route returns a 503 retry page that links back to the site.

`/changelog/` serves a read-only public snapshot through `/api/changelog`. Public reads never call Linear: a scheduled Worker sync writes leaf issues from the Meridian Linear project into the `changelog/public.json` R2 object, and visitors read only that object. The payload carries only status, priority, phase, identifiers, titles, and timestamps; issue descriptions, Linear URLs, and Linear workflow labels stay inside Linear. Roadmap changes belong in Linear, not in the site UI, and the Worker exposes no issue mutation endpoints. The sync reads only the project in `LINEAR_PROJECT_ID` and checks that Linear names it `LINEAR_PROJECT_NAME` (`Meridian`, both in `wrangler.jsonc`). If the name differs, or Linear returns any issue from another project, the sync fails with `linear_wrong_project` and the last published snapshot stays in place. Preview deployments use the separate `changelog/preview.json` object so they cannot overwrite the production snapshot.

Set two Worker secrets before deploying that route: `LINEAR_API_KEY` for scheduled sync, and `CHANGELOG_ADMIN_TOKEN` for the owner-only manual sync endpoint. `wrangler.jsonc` lists both as required, so a deploy that would drop them fails instead. Generate the owner token with `openssl rand -hex 32`, then run `pnpm exec wrangler secret put LINEAR_API_KEY` and `pnpm exec wrangler secret put CHANGELOG_ADMIN_TOKEN`. After the first production deploy, seed the snapshot once with `curl -X POST -H "Authorization: Bearer <owner-token>" https://<your-production-host>/api/changelog/sync`; the 15-minute scheduled sync keeps it current afterward. For local development, copy `.env.example` to `.env` and fill in the same values; never commit the real file. Visitors can read the roadmap without the owner token. The page has no owner controls, and `/changelog/?owner` is deliberately not a management mode.

`pnpm exec wrangler dev` uses an empty local bucket, so `/download/macos` returns that 503 until you add objects with `pnpm exec wrangler r2 object put --local`. Vite dev and preview do not run the Worker.

```sh
pnpm run build
pnpm exec wrangler dev
```

Landing page headings use [Newsreader](https://github.com/productiontype/Newsreader) under the [SIL Open Font License](assets/fonts/Newsreader-OFL.txt). All other text, including the product previews, uses [Geist](https://github.com/vercel/geist-font), with Geist Mono for code and terminal output, under its [SIL Open Font License](assets/fonts/OFL.txt). The Geist Mono file is a Latin subset of the desktop app's `GeistMono-Regular.ttf`. All fonts are served locally. See [third-party notices](public/third-party-notices.txt) for component and icon credits.

To test the production build in Chromium:

```sh
pnpm exec playwright install chromium
pnpm test
```

To run the same checks in WebKit, run `pnpm exec playwright install webkit` and `pnpm test -- --browser=webkit`.

For a local cold-load and heap profile, start `pnpm run preview` and run `node scripts/profile.mjs` in another terminal.
