# Meridian landing page

The landing page uses Vite, React, TypeScript, Tailwind CSS, and shadcn/ui. From the repository root, with Node 22.12 or newer:

```sh
cd web
npm ci
npm run dev
```

Run `npm run build` to type-check, bundle, and prerender the site. `npm run preview` serves that build locally. On a static host, use `web/` as the project root, `npm run build` as the build command, and `dist/` as the output directory. No environment variables or connection to the Meridian runtime are needed.

The workspace preview uses illustrative threads, not real agent runs. The page itself makes no external requests. Its links to releases and documentation go to the private Meridian repository. Update those links and the preview access copy together if distribution changes.

The display font is [Newsreader](https://github.com/productiontype/Newsreader), served locally as two Latin WOFF2 subsets under its [SIL Open Font License](assets/fonts/Newsreader-OFL.txt). Geist is subsetted from the fonts bundled with Meridian's desktop app under its [SIL Open Font License](assets/fonts/OFL.txt).

To test the production build in Chromium:

```sh
npx playwright install chromium
npm test
```

To run the same checks in WebKit, run `npx playwright install webkit` and `npm test -- --browser=webkit`.

For a local cold-load and heap profile, start `npm run preview` and run `node scripts/profile.mjs` in another terminal.
