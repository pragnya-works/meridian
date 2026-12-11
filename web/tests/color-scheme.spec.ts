import { expect, test, type Page } from '@playwright/test';

const pageBackground = (page: Page) => page.evaluate(() => getComputedStyle(document.documentElement).backgroundColor);
const themeColors = (page: Page) => page.locator('meta[name="theme-color"]').evaluateAll((metas) => metas.map((meta) => (meta as HTMLMetaElement).content));
const saved = (page: Page) => page.evaluate(() => localStorage.getItem('meridian-color-scheme'));
const dark = 'rgb(14, 15, 17)';
const light = 'rgb(255, 255, 255)';

test.describe('without JavaScript', () => {
  test.use({ javaScriptEnabled: false });
  for (const scheme of ['light', 'dark'] as const) {
    test(`every page follows a ${scheme} system`, async ({ page }) => {
      await page.emulateMedia({ colorScheme: scheme });
      for (const path of ['/', '/setup/', '/changelog/']) {
        await page.goto(path);
        expect(await pageBackground(page)).toBe(scheme === 'dark' ? dark : light);
        const icons = await page.locator('.color-scheme-toggle svg').evaluateAll((svgs) => svgs.map((svg) => getComputedStyle(svg).color));
        expect(icons.filter((color) => color === 'rgba(0, 0, 0, 0)')).toHaveLength(1);
        expect(icons[scheme === 'dark' ? 0 : 1]).toBe('rgba(0, 0, 0, 0)');
      }
    });
  }
});

test('a saved choice applies before the body is parsed', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'light' });
  await page.addInitScript(() => {
    localStorage.setItem('meridian-color-scheme', 'dark');
    new MutationObserver((_, observer) => {
      if (!document.body) return;
      observer.disconnect();
      (window as unknown as { atBody: string }).atBody = `${document.documentElement.dataset.colorScheme} ${document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]')?.content}`;
    }).observe(document, { childList: true, subtree: true });
  });
  await page.goto('/');
  expect(await page.evaluate(() => (window as unknown as { atBody: string }).atBody)).toBe('dark dark');
  expect(await pageBackground(page)).toBe(dark);
  expect(await themeColors(page)).toEqual(['#0e0f11', '#0e0f11']);
  await expect(page.getByRole('button', { name: 'Dark theme' })).toHaveAttribute('aria-pressed', 'true');
});

test('the toggle saves a choice, keeps it across pages and returns to the system', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'light' });
  await page.goto('/');
  const toggle = page.getByRole('banner').getByRole('button', { name: 'Dark theme' });
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  expect(await pageBackground(page)).toBe(dark);
  expect(await saved(page)).toBe('dark');
  expect(await themeColors(page)).toEqual(['#0e0f11', '#0e0f11']);

  await page.reload();
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('link', { name: 'Setup guide' }).click();
  await expect(page).toHaveURL('/setup/');
  expect(await pageBackground(page)).toBe(dark);
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');

  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
  expect(await saved(page)).toBeNull();
  await expect(page.locator('html')).not.toHaveAttribute('data-color-scheme');
  expect(await themeColors(page)).toEqual(['#ffffff', '#0e0f11']);
  await page.emulateMedia({ colorScheme: 'dark' });
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  expect(await pageBackground(page)).toBe(dark);
});

test('a saved choice outlasts a system change and syncs to other tabs', async ({ context }) => {
  const [first, second] = [await context.newPage(), await context.newPage()];
  for (const page of [first, second]) {
    await page.emulateMedia({ colorScheme: 'dark' });
    await page.goto('/');
  }
  await first.getByRole('button', { name: 'Dark theme' }).click();
  await expect(second.locator('html')).toHaveAttribute('data-color-scheme', 'light');
  await expect(second.getByRole('button', { name: 'Dark theme' })).toHaveAttribute('aria-pressed', 'false');
  await first.emulateMedia({ colorScheme: 'light' });
  await first.emulateMedia({ colorScheme: 'dark' });
  expect(await pageBackground(first)).toBe(light);
});

test.describe('with motion', () => {
  test.use({ reducedMotion: 'no-preference' });
  test('switching recolors at once instead of transitioning', async ({ page }) => {
    await page.emulateMedia({ colorScheme: 'light' });
    await page.goto('/');
    await page.getByRole('button', { name: 'Dark theme' }).waitFor();
    const background = await page.evaluate(() => {
      document.querySelector<HTMLButtonElement>('.color-scheme-toggle')!.click();
      return getComputedStyle(document.querySelector('.hero-actions .btn-outline')!).backgroundColor;
    });
    expect(background).toBe('rgb(24, 25, 28)');
  });
});

test('the brand mark follows the accent in both schemes', async ({ page }) => {
  await page.goto('/');
  const accentFill = () => page.locator('.site-header .brand svg path').nth(1).evaluate((path) => getComputedStyle(path).fill);

  await page.emulateMedia({ colorScheme: 'light' });
  await expect.poll(accentFill).toBe('rgb(91, 96, 230)');
  await page.emulateMedia({ colorScheme: 'dark' });
  await expect.poll(accentFill).toBe('rgb(141, 147, 245)');
});

test('dark surfaces stay dark and keep readable text', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.goto('/');
  await page.getByRole('button', { name: 'All demos' }).click();
  const report = await page.evaluate(() => {
    const rgb = (color: string) => color.match(/[\d.]+/g)!.slice(0, 3).map(Number);
    const luminance = (color: string) => {
      const [r, g, b] = rgb(color).map((v) => (v / 255 <= 0.03928 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4));
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const contrast = (a: string, b: string) => {
      const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
      return (hi + 0.05) / (lo + 0.05);
    };
    const selectors = '.site-header, .shot, .agent-tile, .how-card, .how-node, .chip:not([aria-pressed="true"]), .film-rail, .v-mcp [class*="cb"]';
    const bright = [...document.querySelectorAll(selectors)].filter((element) => {
      const color = getComputedStyle(element).backgroundColor;
      return color !== 'rgba(0, 0, 0, 0)' && luminance(color) > 0.05;
    }).map((element) => element.className);
    const root = getComputedStyle(document.documentElement);
    const page = root.backgroundColor;
    const card = getComputedStyle(document.querySelector('.shot')!).backgroundColor;
    const ink = getComputedStyle(document.querySelector('h1')!).color;
    const muted = getComputedStyle(document.querySelector('.hero-description')!).color;
    return { bright, ink: contrast(ink, page), muted: contrast(muted, page), mutedOnCard: contrast(muted, card) };
  });
  expect(report.bright).toEqual([]);
  expect(report.ink).toBeGreaterThan(7);
  expect(report.muted).toBeGreaterThan(4.5);
  expect(report.mutedOnCard).toBeGreaterThan(4.5);
});

/** Relative luminance of a computed `rgb()` or `rgba()` color, from 0 (black) to 1 (white). */
const luminance = (color: string) => {
  const [r, g, b] = color.match(/[\d.]+/g)!.slice(0, 3).map(Number).map((channel) => {
    const c = channel / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};

/** Each demo's surface color, resolved where the demo sets its palette. */
const demoSurfaces = (page: Page, selector: string) => page.locator(selector).evaluateAll((media) => media.map((element) => {
  const probe = document.createElement('i');
  probe.style.backgroundColor = 'var(--s-bg)';
  element.append(probe);
  const color = getComputedStyle(probe).backgroundColor;
  probe.remove();
  return color;
}));

/** The average color of the halftone's drawn dots on the paper (left) half. */
const halftoneInk = (page: Page) => page.locator('.download-art').evaluate((canvas: HTMLCanvasElement) => {
  const { data } = canvas.getContext('2d')!.getImageData(0, 0, Math.floor(canvas.width / 2), canvas.height);
  const sum = [0, 0, 0];
  let count = 0;
  for (let i = 0; i < data.length; i += 4) {
    if (data[i + 3] < 200) continue;
    for (let c = 0; c < 3; c += 1) sum[c] += data[i + c];
    count += 1;
  }
  return count ? `rgb(${sum.map((value) => Math.round(value / count)).join(', ')})` : 'none';
});

for (const scheme of ['light', 'dark'] as const) {
  test(`demos, the terminal, the runtime card, the download card and the 404 window follow a ${scheme} page, and the hero film stays dark`, async ({ page }) => {
    const matches = (color: string) => (scheme === 'light' ? luminance(color) > 0.6 : luminance(color) < 0.05);
    await page.emulateMedia({ colorScheme: scheme });
    await page.goto('/');

    await page.getByRole('button', { name: 'All demos' }).click();
    const surfaces = await demoSurfaces(page, '.shot-media');
    expect(surfaces.length).toBeGreaterThan(6);
    for (const color of surfaces) expect(matches(color), color).toBe(true);

    expect(matches(await page.locator('.doctor').evaluate((element) => getComputedStyle(element).backgroundColor))).toBe(true);
    const runtimeTitle = await page.locator('.how-runtime-head strong').evaluate((element) => getComputedStyle(element).color);
    expect(luminance(runtimeTitle) < 0.1, runtimeTitle).toBe(scheme === 'light');
    const downloadTitle = await page.locator('#download-title').evaluate((element) => getComputedStyle(element).color);
    expect(luminance(downloadTitle) < 0.1, downloadTitle).toBe(scheme === 'light');
    await page.locator('#download').scrollIntoViewIfNeeded();
    await expect(page.locator('.download-art')).toHaveAttribute('data-state', 'settled');
    const ink = await halftoneInk(page);
    expect(luminance(ink) < 0.3, ink).toBe(scheme === 'light');

    expect(await page.locator('#product-preview .film-window').evaluate((element) => getComputedStyle(element).backgroundColor)).toBe('rgb(19, 20, 22)');
    expect(await page.locator('#product-preview .film-sidebar').evaluate((element) => getComputedStyle(element).backgroundColor)).toBe('rgb(14, 15, 17)');

    await page.locator('#features').getByRole('button', { name: 'Review changes after a turn' }).first().click();
    for (const color of await demoSurfaces(page, '.shot-dialog-media')) expect(matches(color), color).toBe(true);

    await page.goto('/no-such-page');
    expect(matches(await page.locator('.nf-window').evaluate((element) => getComputedStyle(element).backgroundColor))).toBe(true);
  });
}

test('switching the scheme in place recolors the demos and redraws the halftone', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'light' });
  await page.goto('/');
  await page.locator('#download').scrollIntoViewIfNeeded();
  await expect(page.locator('.download-art')).toHaveAttribute('data-state', 'settled');
  const before = luminance(await halftoneInk(page));
  await page.getByRole('banner').getByRole('button', { name: 'Dark theme' }).click();
  await expect.poll(async () => luminance(await halftoneInk(page))).toBeGreaterThan(before + 0.2);
  for (const color of await demoSurfaces(page, '.shot-media')) expect(luminance(color), color).toBeLessThan(0.05);
});
