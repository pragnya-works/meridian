import { fileURLToPath, URL } from 'node:url';
import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import { defineConfig, type Plugin } from 'vite';
import { colorSchemeHead } from './src/color-scheme.ts';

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
  plugins: [react(), tailwindcss(), colorScheme],
  build: isSsrBuild ? undefined : {
    rolldownOptions: {
      input: [
        fileURLToPath(new URL('./index.html', import.meta.url)),
        fileURLToPath(new URL('./setup/index.html', import.meta.url)),
      ],
    },
  },
  resolve: {
    alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) },
  },
}));
