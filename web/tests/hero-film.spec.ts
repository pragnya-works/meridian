import { expect, test } from '@playwright/test';

test('starting the hero camera keeps the first paint stable', async ({ page, browserName }) => {
  test.skip(browserName !== 'chromium', 'Layout Shift API is only available in Chromium');
  await page.setViewportSize({ width: 1350, height: 940 });

  let startReact!: () => void;
  const hydrate = new Promise<void>((resolve) => { startReact = resolve; });
  await page.route('**/assets/index-*.js', async (route) => {
    await hydrate;
    await route.continue();
  });

  try {
    await page.goto('/', { waitUntil: 'commit' });
    await page.evaluate(() => new Promise<void>((resolve) => {
      const observer = new PerformanceObserver((list) => {
        if (list.getEntriesByName('first-contentful-paint').length) {
          observer.disconnect();
          resolve();
        }
      });
      observer.observe({ type: 'paint', buffered: true });
    }));
  } finally {
    startReact();
  }

  await expect(page.locator('.film-world')).toHaveAttribute('style', /transform:/);
  const shift = await page.evaluate(async () => {
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const observer = new PerformanceObserver(() => {});
    observer.observe({ type: 'layout-shift', buffered: true });
    const entries = observer.takeRecords() as (PerformanceEntry & { value: number; hadRecentInput: boolean })[];
    observer.disconnect();
    return entries.filter((entry) => !entry.hadRecentInput).reduce((score, entry) => score + entry.value, 0);
  });
  expect(shift).toBeLessThan(0.02);
});

type FilmFrame = { started: boolean; opacity: number; approval: boolean; current: string | null; progress: number };

for (const width of [390, 1440]) test(`the hero film fades in from its first frame without flashing the poster at ${width}px`, async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await page.setViewportSize({ width, height: 1100 });
  await page.addInitScript(() => {
    const frames = new Map<number, FilmFrame>();
    Object.assign(window, { filmFrames: frames });
    const sample = (time: number) => {
      const world = document.querySelector('.film-world');
      const stage = world?.closest('.film-stage');
      if (!world || !stage) return;
      const progress = [...stage.querySelectorAll('.film-track i, .film-now')].filter((element) =>
        Number(getComputedStyle(element).opacity) > 0 && element.getBoundingClientRect().width > 0.5);
      frames.set(time, {
        started: stage.hasAttribute('data-started'),
        opacity: Number(getComputedStyle(world).opacity),
        approval: !!world.querySelector('.film-approval'),
        current: stage.querySelector('[aria-current="step"]')?.getAttribute('aria-label') ?? null,
        progress: progress.length,
      });
    };
    const native = window.requestAnimationFrame.bind(window);
    window.requestAnimationFrame = (callback) => native((time) => {
      callback(time);
      sample(time);
    });
    const everyFrame = (time: number) => {
      sample(time);
      native(everyFrame);
    };
    native(everyFrame);
  });

  let startReact!: () => void;
  const hydrate = new Promise<void>((resolve) => { startReact = resolve; });
  await page.route('**/assets/index-*.js', async (route) => {
    await hydrate;
    await route.continue();
  });
  try {
    await page.goto('/', { waitUntil: 'commit' });
    await page.evaluate(() => new Promise<void>((resolve) => {
      const observer = new PerformanceObserver((list) => {
        if (list.getEntriesByName('first-contentful-paint').length) {
          observer.disconnect();
          resolve();
        }
      });
      observer.observe({ type: 'paint', buffered: true });
    }));
  } finally {
    startReact();
  }

  const stage = page.locator('#product-preview .film-stage');
  await expect(stage).toHaveAttribute('data-started', '');
  await expect(stage.locator('.film-world')).toHaveCSS('opacity', '1');
  const frames = await page.evaluate(() =>
    [...(window as unknown as { filmFrames: Map<number, FilmFrame> }).filmFrames]
      .sort(([a], [b]) => a - b)
      .map(([, frame]) => frame));

  const before = frames.filter((frame) => !frame.started);
  const after = frames.filter((frame) => frame.started);
  expect(before.length).toBeGreaterThan(0);
  expect(before.filter((frame) => frame.opacity > 0 || frame.progress > 0)).toEqual([]);
  expect(after.filter((frame) => frame.approval || frame.current !== 'Start a thread')).toEqual([]);
  const opacities = after.map((frame) => frame.opacity);
  expect(opacities[0]).toBeLessThan(0.2);
  expect(opacities.filter((opacity, index) => index && opacity < opacities[index - 1])).toEqual([]);
});

test('the hero poster stays visible without JavaScript or motion', async ({ browser }) => {
  for (const options of [{ javaScriptEnabled: false, reducedMotion: 'no-preference' as const }, { reducedMotion: 'reduce' as const }]) {
    const context = await browser.newContext({ ...options, viewport: { width: 1440, height: 1100 } });
    const page = await context.newPage();
    await page.goto('/');
    const world = page.locator('#product-preview .film-world');
    await expect(world).toHaveCSS('opacity', '1');
    await expect(world.locator('.film-approval')).toBeInViewport();
    await expect(page.locator('#product-preview [aria-current="step"]')).toHaveAccessibleName('Approve what runs');
    await context.close();
  }
});
