// Renders the social card from the built site: the real prerendered app window,
// brand and headline, set in the site's own stylesheet and fonts at 1200 by 630.
// Also renders the PNG touch icon from the Meridian mark, as a full-bleed tile
// that iOS and link unfurlers round themselves.
// Run `npm run build` first, then `npm run og`.
import { readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { chromium } from '@playwright/test';
import { preview } from 'vite';

const file = (path) => fileURLToPath(new URL(path, import.meta.url));
const mark = await readFile(file('../assets/meridian-mark.svg'), 'utf8');

/** The mark's tile without its shadow, outline or corner radius, cropped to the tile. */
function tileIcon(svg) {
  const edits = [
    [/viewBox="[^"]*"/, 'viewBox="47 44 418 418"'],
    [/<rect[^>]*opacity="[^"]*"\/>\s*/, ''],
    [/<rect[^>]*stroke="[^"]*"[^>]*\/>\s*/, ''],
    [/(<rect[^>]*fill="url\(#tile\)")/, (tile) => tile.replace(/rx="[^"]*"/, 'rx="0"')],
  ];
  return edits.reduce((text, [pattern, replace]) => {
    if (!pattern.test(text)) throw new Error(`The Meridian mark no longer matches ${pattern}`);
    return text.replace(pattern, replace);
  }, svg);
}
const marks = ['Codex', 'Claude Code', 'OpenCode', 'Gemini CLI', 'Devin', 'Factory Droid'];

const css = /* css */ `
  html, body { margin: 0; width: 1200px; height: 630px; overflow: hidden; background: #f7f6f2; }
  .og {
    position: relative;
    width: 1200px;
    height: 630px;
    overflow: hidden;
    isolation: isolate;
    background: radial-gradient(80% 100% at 0% 0%, #fcfbf8 0%, #f7f6f2 55%, #f2f1ec 100%);
  }
  .og-copy { position: absolute; top: 64px; bottom: 50px; left: 72px; display: flex; flex-direction: column; width: 500px; }
  .og-copy .brand { gap: 11px; font-size: 24px; letter-spacing: -0.03em; color: var(--ink); }
  .og-eyebrow { display: inline-flex; align-items: center; gap: 9px; margin-top: auto; color: var(--ink-2); font-size: 16px; font-weight: 500; letter-spacing: 0.005em; }
  .og-eyebrow i { width: 7px; height: 7px; border-radius: 50%; background: var(--accent); }
  .og-copy h1 { margin-top: 20px; color: #262521; font-size: 66px; line-height: 0.98; letter-spacing: -0.046em; }
  .og-copy h1 span { display: block; }
  .og-lede { margin-top: 22px; color: var(--muted); font-size: 21px; line-height: 1.45; letter-spacing: -0.01em; text-wrap: balance; }
  .og-marks { display: flex; align-items: center; gap: 18px; margin-top: auto; color: var(--ink-2); }
  .og-marks small { margin-left: 4px; color: var(--muted); font-size: 15px; font-weight: 500; letter-spacing: -0.005em; }
  .og-stage {
    position: absolute;
    top: 64px;
    left: 636px;
    width: 720px;
    height: 640px;
    border: 1px solid #e4e1da;
    border-radius: 24px;
    background:
      radial-gradient(circle, #4b483122 0.7px, transparent 0.8px) 0 0 / 11px 11px,
      radial-gradient(60% 70% at 50% 40%, #e9e8f3 0%, transparent 70%),
      radial-gradient(ellipse at 50% 42%, #dedbd5, #efeee9 85%);
  }
  .og .film-world { top: 112px; left: 684px; transform: scale(0.8); transform-origin: 0 0; }
`;

function compose({ css, marks }) {
  const take = (selector, root = document) => {
    const node = root.querySelector(selector);
    if (!node) throw new Error(`Missing ${selector} on the landing page`);
    return node.cloneNode(true);
  };
  const tiles = [...document.querySelectorAll('#agents .agent-tile:not(.is-custom)')];
  const brand = take('.site-header .brand');
  const title = take('#hero-title');
  const world = take('.film-world');
  brand.querySelector('svg').setAttribute('width', '34');
  brand.querySelector('svg').setAttribute('height', '34');
  title.removeAttribute('id');

  const card = document.createElement('div');
  card.className = 'og';
  card.innerHTML = `
    <div class="og-stage"></div>
    <div class="og-copy">
      <div class="og-eyebrow"><i></i>Private preview for macOS</div>
      <p class="og-lede">Run your coding agents side&nbsp;by&nbsp;side and pick up threads later.</p>
      <div class="og-marks"><small>and ${tiles.length - marks.length} more</small></div>
    </div>`;
  const copy = card.querySelector('.og-copy');
  copy.prepend(brand);
  card.querySelector('.og-lede').before(title);
  card.querySelector('.og-marks small').before(...marks.map((name) => {
    const tile = tiles.find((item) => item.querySelector('strong')?.textContent === name);
    if (!tile) throw new Error(`Missing the ${name} agent tile`);
    const icon = take('.provider-icon', tile);
    icon.style.width = icon.style.height = '24px';
    return icon;
  }));
  card.append(world);
  const style = document.createElement('style');
  style.textContent = css;
  document.head.append(style);
  document.body.replaceChildren(card);
}

const server = await preview({
  root: fileURLToPath(new URL('..', import.meta.url)),
  logLevel: 'warn',
  preview: { host: '127.0.0.1', port: 0, open: false },
});
const browser = await chromium.launch();
try {
  const page = await browser.newPage({
    viewport: { width: 1200, height: 630 },
    deviceScaleFactor: 2,
    javaScriptEnabled: false,
    reducedMotion: 'reduce',
  });
  await page.goto(server.resolvedUrls.local[0]);
  await page.evaluate(compose, { css, marks });
  const missing = await page.evaluate(async () => {
    await document.fonts.ready;
    return ['Geist', 'Geist Mono', 'Newsreader'].filter((family) =>
      ![...document.fonts].some((font) => font.family.replace(/"/g, '') === family && font.status === 'loaded'));
  });
  if (missing.length) throw new Error(`Fonts did not load: ${missing.join(', ')}`);
  await page.screenshot({ path: file('../public/og.jpg'), type: 'jpeg', quality: 92 });

  const icon = await browser.newPage({ viewport: { width: 180, height: 180 } });
  await icon.setContent(`<style>body{margin:0}svg{display:block;width:180px;height:180px}</style>${tileIcon(mark)}`);
  await icon.screenshot({ path: file('../public/apple-touch-icon.png') });
} finally {
  await browser.close();
  await server.close();
}
