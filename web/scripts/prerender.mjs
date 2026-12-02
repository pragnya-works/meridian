import { readFile, writeFile } from 'node:fs/promises';
import { render } from '../.vite/prerender/entry-server.js';

const index = new URL('../dist/index.html', import.meta.url);
const template = await readFile(index, 'utf8');
const root = '<div id="root"></div>';
if (!template.includes(root)) throw new Error('Missing app root in the built page');

await writeFile(index, template.replace(root, () => `<div id="root">${render()}</div>`));
