import { readFile, writeFile } from 'node:fs/promises';
import { render } from '../.vite/prerender/entry-server.js';

const root = '<div id="root"></div>';
const pages = { landing: 'index.html', setup: 'setup/index.html', changelog: 'changelog/index.html' };

await Promise.all(Object.entries(pages).map(async ([page, path]) => {
  const index = new URL(`../dist/${path}`, import.meta.url);
  const template = await readFile(index, 'utf8');
  if (!template.includes(root)) throw new Error(`Missing app root in ${path}`);
  await writeFile(index, template.replace(root, () => `<div id="root">${render(page)}</div>`));
}));
