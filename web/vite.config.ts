import { writeFile } from 'node:fs/promises';
import { fileURLToPath, URL } from 'node:url';
import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import { defineConfig, type Plugin } from 'vite';
import { colorSchemeHead } from './src/color-scheme.ts';
import { crawlAsset, headMarkup, type PublicPage } from './src/seo.ts';

function pageForHtml(filename: string | undefined): PublicPage | 'missing' {
  const file = filename?.replaceAll('\\', '/') ?? '';
  if (file.endsWith('/404.html')) return 'missing';
  if (file.endsWith('/setup/index.html')) return 'setup';
  if (file.endsWith('/changelog/index.html')) return 'changelog';
  return 'landing';
}

function siteSeo(emitFiles: boolean): Plugin {
  return {
    name: 'meridian-seo',
    transformIndexHtml: {
      order: 'pre',
      handler(html, ctx) {
        const page = pageForHtml(ctx.filename);
        if (page === 'missing' ? html.includes('name="robots"') : html.includes('id="site-jsonld"')) return html;
        const withoutTitle = html.replace(/[ \t]*<title>[\s\S]*?<\/title>\n?/, '');
        return withoutTitle.replace('</head>', () => `  ${headMarkup(page)}\n</head>`);
      },
    },
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const file = crawlAsset(req.url?.split('?')[0]);
        if (!file) return next();
        res.setHeader('Content-Type', file.type);
        res.end(file.body);
      });
    },
    async closeBundle() {
      if (!emitFiles) return;
      for (const name of ['sitemap.xml', 'robots.txt', 'llms.txt']) {
        const file = crawlAsset(`/${name}`);
        if (!file) continue;
        await writeFile(new URL(name, new URL('./dist/', import.meta.url)), file.body);
      }
    },
  };
}

const colorScheme: Plugin = {
  name: 'meridian-color-scheme',
  transformIndexHtml(html) {
    const viewport = '<meta name="viewport" content="width=device-width, initial-scale=1">';
    if (!html.includes(viewport)) throw new Error('Missing the viewport meta tag that the color scheme tags follow');
    return html.replace(viewport, () => `${viewport}\n  ${colorSchemeHead}`);
  },
};

export default defineConfig(({ isSsrBuild }) => ({
  base: './',
  plugins: [react(), tailwindcss(), colorScheme, siteSeo(!isSsrBuild)],
  build: isSsrBuild ? undefined : {
    rolldownOptions: {
      input: [
        fileURLToPath(new URL('./index.html', import.meta.url)),
        fileURLToPath(new URL('./setup/index.html', import.meta.url)),
        fileURLToPath(new URL('./changelog/index.html', import.meta.url)),
        fileURLToPath(new URL('./404.html', import.meta.url)),
      ],
    },
  },
  resolve: {
    alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) },
  },
}));
