// Renders the social card from the built site's stylesheet and fonts. The
// composition is deliberately static: a cropped workspace, parallel agent
// threads, a passing test, and the resulting diff. Run `pnpm run build` first,
// then `pnpm run og`.
import { readFile, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { chromium } from '@playwright/test';
import { preview } from 'vite';

const file = (path) => fileURLToPath(new URL(path, import.meta.url));
const touchIcon = await readFile(file('../assets/meridian-touch-icon.svg'), 'utf8');

const iconFiles = {
  mark: '../../design/brand/mark-on-light.svg',
  sidebarMark: '../../design/brand/mark-on-dark.svg',
  pencil: '../../crates/meridian-ui/assets/meridian/pencil.svg',
  'caret-down': '../../crates/meridian-ui/assets/phosphor/caret-down.svg',
  'caret-right': '../../crates/meridian-ui/assets/phosphor/caret-right.svg',
  check: '../../crates/meridian-ui/assets/phosphor/check.svg',
  'dots-three': '../../crates/meridian-ui/assets/phosphor/dots-three.svg',
  'file-text': '../../crates/meridian-ui/assets/phosphor/file-text.svg',
  'folder-simple': '../../crates/meridian-ui/assets/phosphor/folder-simple.svg',
  plus: '../../crates/meridian-ui/assets/phosphor/plus.svg',
  'sidebar-rounded': '../../crates/meridian-ui/assets/phosphor/sidebar-rounded.svg',
  terminal: '../../crates/meridian-ui/assets/phosphor/terminal.svg',
  claude: '../assets/providers/claude.svg',
  codex: '../assets/providers/codex.svg',
  gemini: '../assets/providers/gemini.svg',
  opencode: '../assets/providers/opencode.svg',
};
const icons = Object.fromEntries(await Promise.all(Object.entries(iconFiles).map(async ([name, path]) => [
  name,
  `data:image/svg+xml;base64,${(await readFile(file(path))).toString('base64')}`,
])));

const css = /* css */ `
  @font-face { font-family: OGSans; src: local("AvenirNext-DemiBold"); }
  @font-face { font-family: OGSerif; src: local("HoeflerText-Regular"); }
  @font-face { font-family: OGSerifItalic; src: local("HoeflerText-Italic"); }

  html, body { margin: 0; overflow: hidden; }
  body { zoom: 2; width: 1200px; height: 630px; }
  body { position: relative; background: #f5f4f8; color: #15161b; font-family: Geist, system-ui, sans-serif; text-align: center; }
  .og-scene { position: absolute; inset: 0; overflow: hidden; }
  .og-background { position: absolute; inset: 0; width: 1200px; height: 630px; }

  .og-word { display: flex; position: absolute; inset: 36px 0 auto; height: 76px; align-items: center; justify-content: center; gap: 19px; font: 80px/1 OGSans; letter-spacing: -0.052em; }
  .og-word img { width: 70px; height: 70px; }
  .og-word span { transform: translateY(3px); }
  .og-tagline { position: absolute; top: 153px; left: 50%; width: max-content; transform: translate(-50%, -50%); font: 47px/1 OGSerif; letter-spacing: -0.026em; word-spacing: 1px; }
  .og-tagline em { font: inherit; font-family: OGSerifItalic; letter-spacing: -0.018em; word-spacing: 2px; }
  .og-scene * { animation: none; }

  .og-frame { position: absolute; top: 215px; left: 120px; width: 960px; height: 700px; overflow: hidden; border-radius: 20px; background: #111214; box-shadow: 0 0 0 1px #0005, 0 0 0 7px #ffffff59, 0 0 0 8px #ffffff88, 0 16px 40px -6px #16142e69, 0 52px 112px -15px #17133680; }
  .og-frame::after { content: ""; position: absolute; inset: 0; border: 1px solid #ffffff29; border-radius: inherit; background: linear-gradient(155deg, #ffffff08, transparent 35%); box-shadow: inset 0 1px 1px #ffffff14; pointer-events: none; }
  .og-window { position: absolute; inset: 0; transform: scale(1.28); transform-origin: 0 0; width: 750px; height: 546px; border-radius: 15px; grid-template-columns: 244px 1fr; --f-faint: #96969f; --f-muted: #b0b0bb; --f-border: #2c2c30; --f-strong: #f6f6f9; }

  .og-icon { display: inline-block; flex: none; width: var(--size, 14px); height: var(--size, 14px); background: currentColor; mask: var(--icon) center / contain no-repeat; }
  .film-lights { align-items: center; }
  .film-lights .og-icon { margin-left: 10px; color: var(--f-muted); }
  .film-brand { margin-top: 16px; }
  .film-brand img { width: 17px; height: 17px; }
  .film-new { margin-top: 12px; }
  .film-new kbd { margin-left: auto; padding: 0 4px; border: 1px solid #333338; border-radius: 4px; color: #acacb5; font-size: 11px; }
  .film-caption { margin-top: 16px; }
  .film-thread { height: 31px; padding-left: 10px; gap: 8px; }
  .film-thread[data-selected="true"] { background: #28292e; }
  .film-thread-title { letter-spacing: -0.013em; }
  .film-thread .og-icon { width: 16px; height: 16px; color: var(--f-strong); }
  .film-thread-time { width: 22px; font-family: Geist; font-size: 11px; text-align: right; }
  .film-row-spinner { width: 10px; height: 10px; transform: rotate(-38deg); }
  .film-header { padding-inline: 22px 17px; }
  .film-header-title strong { letter-spacing: -0.012em; }
  .film-header-actions .og-icon:first-child { color: var(--f-strong); }

  .og-column { display: flex; flex-direction: column; margin: 12px 22px; }
  .film-tool-icon { display: flex; }
  .film-chip { color: #dedee4; }
  .og-window .film-tool { height: 27px; padding: 0; gap: 9px; }
  .og-window .film-tool::before { display: none; }
  .og-window .film-pass { color: #72dca6; font-size: 12.5px; font-weight: 500; }
  .og-window .film-reply { margin: 8px 0 6px; line-height: 1.49; letter-spacing: -0.006em; }
  .og-window .film-changes { margin: 8px 0 0; box-shadow: 0 7px 14px #0002; }
  .og-window .film-changes .film-card-head { height: 36px; padding: 0 12px; }
  .og-window .film-card-head .film-counts { margin-left: 2px; }
  .og-window .film-file { height: 32px; padding: 0 13px; gap: 10px; }
  .og-window .film-hunk { border-top: 1px solid var(--f-border); }
  .og-window .film-hunk-inner { padding: 0; }
  .og-window .film-hunk-line { grid-template-columns: 39px 19px 1fr; font-size: 12px; line-height: 23px; opacity: 1; }
  .og-window .film-hunk-line:first-child, .og-window .film-hunk-line:last-child { margin: 0; }
  .og-window .film-hunk-no { color: #96969f; }
  .og-window .film-hunk-line[data-mark="+"] .film-hunk-no { color: #6bc08e; }
  .og-window .film-hunk-line[data-mark="-"] .film-hunk-no { color: #e28484; }
`;

const threads = [
  ['Fix webhook retries', 'codex', 'now', 'input', true],
  ['Review cache policy', 'claude', '2m', 'live', false],
  ['Add rate limits', 'opencode', '4m', 'live', false],
  ['Draft release notes', 'gemini', '8m', 'input', false],
];
const hunk = [
  [42, '-', 'payments.charge(amount).await?;'],
  [42, '+', 'let key = order.id.to_string();'],
  [43, '+', 'payments.charge_once(amount, &key).await?;'],
];

function paintDawn() {
  const width = 2400;
  const height = 1260;
  const canvas = document.querySelector('.og-background');
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext('2d', { alpha: false });
  const image = context.createImageData(width, height);
  const pixels = image.data;
  const stops = [
    [-300, [250, 249, 245]], [-194, [246, 246, 249]], [-89, [219, 221, 251]],
    [10, [162, 170, 255]], [94, [96, 102, 234]], [152, [75, 72, 220]],
    [215, [123, 145, 255]], [263, [169, 178, 255]], [350, [60, 56, 199]], [480, [117, 130, 252]],
  ];
  const gauss = (value, sigma) => Math.exp(-((value / sigma) ** 2));
  const tone = (t, channel) => {
    if (t <= stops[0][0]) return stops[0][1][channel];
    for (let i = 1; i < stops.length; i += 1) {
      if (t <= stops[i][0]) {
        const [at, from] = stops[i - 1];
        const [to, next] = stops[i];
        return from[channel] + (next[channel] - from[channel]) * ((t - at) / (to - at));
      }
    }
    return stops.at(-1)[1][channel];
  };

  for (let y = 0; y < height; y += 1) {
    const yy = (y + 0.5) / 2;
    for (let x = 0; x < width; x += 1) {
      const xx = (x + 0.5) / 2;
      // Blend two elliptical arcs, then light the ridges along their contours.
      const left = Math.hypot((xx - 680) * 0.94, (yy + 349) * 1.03) - 721;
      const right = Math.hypot((xx - 388) * 0.85, (yy + 594) * 1.04) - 902;
      const fold = Math.max(left, right) + 48 * Math.log1p(Math.exp(-Math.abs(left - right) / 48)) - 80 * gauss(xx - 630, 427) * gauss(yy - 168, 169);
      const band = (fold + 0.00086 * fold * fold) / 18.2;
      const phase = ((band % 1) + 1) % 1;
      const face = phase ** 1.9 - 0.35;
      const gleam = gauss(phase - 0.934, 0.057) + gauss(phase - 0.92, 0.023);
      const t = fold + 12 * face + 38 * gauss(yy - 420, 119) - 16 * gauss(xx - 1120, 132);
      const presence = Math.min(1, Math.max(0, (fold + 114) / 207)) * (1 - 0.87 * gauss(xx - 610, 385) * gauss(yy - 134, 128));
      const lift = gleam * (0.32 + 0.94 * gauss(t - 94, 74) + gauss(t - 251, 68)) + face * 1.2 - gauss(phase - 0.12, 0.16) * 0.37;
      // Coordinate-based grain keeps regeneration deterministic.
      let hash = Math.imul(x + 1, 374761393) + Math.imul(y + 1, 668265263);
      hash = Math.imul(hash ^ (hash >>> 13), 1274126177);
      const grain = (((hash ^ (hash >>> 16)) >>> 0) / 4294967295 - 0.5) * 2.96;
      const offset = (y * width + x) * 4;
      for (let channel = 0; channel < 3; channel += 1) {
        const brighten = lift * presence * [32, 33, 24][channel];
        const bloom = (gauss(t - 92, 36) * gauss(yy - 278, 164) + gauss(t - 255, 26)) * [25, 31, 38][channel];
        pixels[offset + channel] = Math.max(0, Math.min(255, tone(t, channel) + brighten + bloom + grain));
      }
      pixels[offset + 3] = 255;
    }
  }
  context.putImageData(image, 0, 0);
}

function compose({ css, icons, threads, hunk }) {
  const icon = (name, size = 14, className = '') =>
    `<b class="og-icon ${className}" style="--icon:url(${icons[name]});--size:${size}px"></b>`;
  const escapeHtml = (text) => text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');

  const scene = document.createElement('div');
  scene.className = 'og-scene';
  scene.insertAdjacentHTML('beforeend', `
    <canvas class="og-background"></canvas>
    <div class="og-word"><img alt="" src="${icons.mark}"><span>Meridian</span></div>
    <div class="og-tagline">One place for your <em>coding agents.</em></div>
    <div class="og-frame">
      <div class="film-window og-window">
        <div class="film-sidebar">
          <div class="film-lights"><i></i><i></i><i></i>${icon('sidebar-rounded')}</div>
          <div class="film-brand"><img alt="" src="${icons.sidebarMark}">Meridian</div>
          <div class="film-new">${icon('pencil')}New thread<kbd>&#8984;N</kbd></div>
          <div class="film-caption"><span>Projects</span>${icon('plus', 12)}</div>
          <div class="film-project">${icon('caret-down', 10)}${icon('folder-simple')}<span>atlas-api</span></div>
          <ul class="film-threads">${threads.map(([title, agent, time, status, selected]) => `
            <li class="film-thread" data-selected="${selected}">
              <span class="film-dot-slot"><i class="${status === 'live' ? 'film-row-spinner' : 'film-dot'}" data-status="${status}"></i></span>
              <span class="film-thread-title">${title}</span>${icon(agent)}<span class="film-thread-time">${time}</span>
            </li>`).join('')}
          </ul>
        </div>
        <div class="film-main">
          <div class="film-header"><div class="film-header-title"><strong>Fix webhook retries</strong><span class="film-header-actions">${icon('codex', 16)}${icon('file-text', 15)}${icon('terminal', 16)}${icon('dots-three', 16)}</span></div></div>
          <div class="og-column">
            <div class="film-tool"><span class="film-tool-icon">${icon('terminal', 15)}</span>Ran <code class="film-chip">cargo test --workspace</code><span class="film-pass">${icon('check', 13)}42 passed</span></div>
            <p class="film-reply">Webhook retries no longer charge customers twice.</p>
            <div class="film-card film-changes">
              <div class="film-card-head">${icon('pencil', 14, 'film-muted')}<strong>2 files changed</strong><span class="film-counts"><span class="film-add">+26</span><span class="film-del">-1</span></span>${icon('caret-down', 11, 'film-push film-muted')}</div>
              <div class="film-file" data-open="true">${icon('caret-right', 10, 'film-file-caret')}<code>src/webhooks/payments.rs</code><span class="film-counts"><span class="film-add">+2</span><span class="film-del">-1</span></span></div>
              <div class="film-hunk" data-open="true"><div class="film-hunk-inner">${hunk.map(([line, mark, code]) => `
                <span class="film-hunk-line" data-mark="${mark}"><span class="film-hunk-no">${line}</span><span>${mark}</span><span>${escapeHtml(code)}</span></span>`).join('')}
              </div></div>
              <div class="film-file">${icon('caret-right', 10, 'film-file-caret')}<code>tests/webhook_retries.rs</code><span class="film-counts"><span class="film-add">+24</span></span></div>
            </div>
          </div>
        </div>
      </div>
    </div>`);

  const style = document.createElement('style');
  style.textContent = css;
  document.head.append(style);
  document.body.replaceChildren(scene);
}

const server = await preview({
  root: fileURLToPath(new URL('..', import.meta.url)),
  logLevel: 'warn',
  preview: { host: '127.0.0.1', port: 0, open: false },
});
const browser = await chromium.launch();
try {
  const page = await browser.newPage({
    viewport: { width: 2400, height: 1260 },
    reducedMotion: 'reduce',
  });
  // Keep the app from hydrating. Disabling scripting also hides canvas in Chromium.
  await page.route('**/*.js', (route) => route.abort());
  await page.goto(server.resolvedUrls.local[0]);
  await page.evaluate(compose, { css, icons, threads, hunk });
  await page.evaluate(paintDawn);
  const missing = await page.evaluate(async () => {
    await Promise.all([document.fonts.ready, ...Array.from(document.images, (img) => img.decode())]);
    return ['Geist', 'Geist Mono', 'OGSans', 'OGSerif', 'OGSerifItalic'].filter((family) =>
      ![...document.fonts].some((font) => font.family.replace(/"/g, '') === family && font.status === 'loaded'));
  });
  if (missing.length) throw new Error(`Fonts did not load: ${missing.join(', ')}`);
  const jpeg = await page.screenshot({ type: 'jpeg', quality: 92 });
  if (jpeg.length >= 600_000) throw new Error(`The social card is ${jpeg.length} bytes; the limit is 600000`);
  await writeFile(file('../public/og.jpg'), jpeg);

  const icon = await browser.newPage({ viewport: { width: 180, height: 180 } });
  await icon.setContent(`<style>body{margin:0}svg{display:block;width:180px;height:180px}</style>${touchIcon}`);
  await icon.screenshot({ path: file('../public/apple-touch-icon.png') });
} finally {
  await browser.close();
  await server.close();
}
