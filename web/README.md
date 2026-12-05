# Meridian landing page

The landing page uses Vite, React, TypeScript, and Tailwind CSS. From the repository root, with Node 22.12 or newer:

```sh
cd web
npm ci
npm run dev
```

Run `npm run build` to type-check, bundle, and prerender the site. `npm run preview` serves the static build locally. The hero film and feature demos are illustrations, not real agent runs.

The hero film lives in `src/components/product-film.tsx`, and its storyboard is in `src/components/film-script.ts`. Every frame is a function of the film time, so the film loops, pauses and jumps to a chapter like a video. The prerendered page and reduced-motion visitors see each chapter's poster frame instead of the animation.

The social card at `public/og.jpg` is rendered from the built site: the prerendered app window, brand and headline, in the site's own fonts. The same script renders `public/apple-touch-icon.png` from the Meridian mark. After changing the hero or the film's poster frame, run `npm run build && npm run og`, then rebuild. The card's address and size are declared in the `og:` and `twitter:` tags of `index.html` and `setup/index.html`. `src/site.tsx` repeats each page's title, description and canonical address so in-place navigation keeps them, and a test fails if the two drift.

The landing page and the public setup guide at `/setup/` are prerendered as static HTML. With JavaScript, links between them navigate in place. The guide does not require GitHub access and loads separately from the landing page's demos.

### Deploying to Cloudflare Workers

Connect the Git repository to the `meridian` Worker. Set the production branch to `main`, root directory to `web`, build command to `npm run build`, and deploy command to `npx wrangler deploy`. The checked-in `wrangler.jsonc` uploads the prerendered `dist` and routes `/download/macos` to the Worker. Do not enable Wrangler's automatic Vite setup: it changes the output of the Node prerender build.

Under **Settings → Build → Build watch paths**, set the include path to `web/*` and the exclude path to `web/README.md`. This setting lives in Cloudflare, not in the repository. Without it, every push to `main` rebuilds and redeploys the site, including commits that only touch the desktop app.

In the Worker's **Settings → Variables and Secrets**, add `MERIDIAN_DOWNLOAD_TOKEN` as a **Secret** for production and any preview that should serve downloads. Use a fine-grained GitHub token scoped to `shubho0908/meridian` with **Contents: Read-only**. Do not use the Codemagic publishing token.

Each download link checks GitHub for the newest published release with an uploaded `Meridian-macOS-universal.dmg`, including prereleases. That lookup is never cached, so a click after a new release always resolves the new asset. The Worker redirects to an immutable same-origin URL containing the asset ID, then streams the private GitHub asset without exposing the download credential; only those immutable artifact responses are edge-cached. Visitors do not need access to the repository, and new releases do not require a site rebuild.

To test the route locally, add the read-only token to a gitignored `web/.dev.vars` file, then run the following from `web/`. Vite dev and preview do not run the Worker. Without a token, the route returns a 503 with a link to GitHub Releases.

```sh
npm run build
npx wrangler dev
```

Landing page headings use [Newsreader](https://github.com/productiontype/Newsreader) under the [SIL Open Font License](assets/fonts/Newsreader-OFL.txt). All other text, including the product previews, uses [Geist](https://github.com/vercel/geist-font), with Geist Mono for code and terminal output, under its [SIL Open Font License](assets/fonts/OFL.txt). The Geist Mono file is a Latin subset of the desktop app's `GeistMono-Regular.ttf`. All fonts are served locally. See [third-party notices](public/third-party-notices.txt) for component and icon credits.

To test the production build in Chromium:

```sh
npx playwright install chromium
npm test
```

To run the same checks in WebKit, run `npx playwright install webkit` and `npm test -- --browser=webkit`.

For a local cold-load and heap profile, start `npm run preview` and run `node scripts/profile.mjs` in another terminal.
