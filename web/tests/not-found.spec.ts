import { expect, test, type Page, type Response } from '@playwright/test';

const destinations = [
  ['Product', '/'],
  ['Changelog', '/changelog/'],
  ['Setup guide', '/setup/'],
] as const;

async function expectCompletePage(page: Page) {
  await expect(page.getByRole('heading', { level: 1 })).toHaveText('Nothing lives at this address.');
  await expect(page.getByText('404 · Page not found')).toBeVisible();
  await expect(page.getByRole('link', { name: 'Back to Meridian' })).toHaveAttribute('href', '/');
  const choices = page.getByRole('region', { name: 'Pages that exist' }).getByRole('list', { name: 'There’s no page at that address. These ones exist:' });
  await expect(choices.getByRole('link')).toHaveCount(destinations.length);
  for (const [name, href] of destinations) {
    const link = choices.getByRole('link', { name, exact: true });
    await expect(link).toBeVisible();
    await expect(link).toHaveAttribute('href', href);
  }
}

for (const path of ['/no-such-page', '/deep/a/b/missing']) {
  test(`${path} is a 404 that offers a way back`, async ({ page }) => {
    const response = await page.goto(path);
    expect(response?.status()).toBe(404);
    await expectCompletePage(page);
    await expect(page.locator('[data-path]')).toHaveText([path, path]);
  });
}

test('a deep 404 loads its stylesheet and fonts from the site root', async ({ page, baseURL }) => {
  const assets: Response[] = [];
  page.on('response', (response) => {
    const url = new URL(response.url());
    if (url.origin === new URL(baseURL!).origin && ['stylesheet', 'font', 'image'].includes(response.request().resourceType())) assets.push(response);
  });
  await page.goto('/deep/a/b/missing');
  await page.evaluate(() => document.fonts.ready);

  const preloads = await page.locator('link[rel="preload"][as="font"]').evaluateAll((links) => links.map((link) => (link as HTMLLinkElement).href));
  expect(preloads.length).toBeGreaterThan(0);
  const stylesheets = await page.locator('link[rel="stylesheet"]').evaluateAll((links) => links.map((link) => (link as HTMLLinkElement).href));
  expect(stylesheets).toHaveLength(1);
  for (const url of [...preloads, ...stylesheets]) {
    expect(new URL(url).pathname, url).toMatch(/^\/assets\//);
    const response = assets.find((entry) => entry.url() === url);
    expect(response, url).toBeDefined();
    expect(response!.status(), url).toBeLessThan(400);
  }
  for (const response of assets) expect(response.status(), response.url()).toBeLessThan(400);

  const heading = page.getByRole('heading', { level: 1 });
  expect(await heading.evaluate((element) => getComputedStyle(element).fontFamily)).toMatch(/^Newsreader\b/);
  expect(await page.evaluate(() => document.fonts.check('16px Newsreader'))).toBe(true);
});

test('the requested path is written as text, never as markup', async ({ page }) => {
  const markup = '/<script>window.injected(1)</script><b>bold</b>';
  await page.addInitScript(() => {
    (window as { injected?: () => void }).injected = () => { document.documentElement.dataset.injected = 'yes'; };
  });
  const response = await page.goto(markup);
  expect(response?.status()).toBe(404);
  await expect(page.locator('[data-path]')).toHaveText([markup, markup]);
  expect(await page.locator('.nf-window script, .nf-window b').count()).toBe(0);
  await expect(page.locator('html')).not.toHaveAttribute('data-injected');
});

test('the requested path keeps its query, drops its hash, and is capped at 80 characters', async ({ page }) => {
  await page.goto('/old?ref=mail#top');
  await expect(page.locator('.nf-bubble [data-path]')).toHaveText('/old?ref=mail');

  const exact = `/${'a'.repeat(79)}`;
  await page.goto(exact);
  await expect(page.locator('.nf-bubble [data-path]')).toHaveText(exact);

  const over = `/${'a'.repeat(50)}${'b'.repeat(30)}`;
  await page.goto(over);
  const capped = await page.locator('.nf-bubble [data-path]').textContent();
  expect(capped).toHaveLength(80);
  expect(capped).toBe(`${over.slice(0, 52)}…${over.slice(-27)}`);
});

test('a malformed escape still shows the raw path', async ({ page }) => {
  const response = await page.goto('/broken%E0%A4%A');
  expect(response?.status()).toBe(404);
  await expect(page.locator('.nf-bubble [data-path]')).toHaveText('/broken%E0%A4%A');
});

test.describe('without JavaScript', () => {
  test.use({ javaScriptEnabled: false });

  test('the 404 shows its fallback path and is still complete', async ({ page }) => {
    const response = await page.goto('/deep/a/b/missing');
    expect(response?.status()).toBe(404);
    await expectCompletePage(page);
    await expect(page.locator('[data-path]')).toHaveText(['this address', 'this address']);
  });
});

test('the 404 fits a 320px phone without horizontal scrolling', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 700 });
  await page.goto('/a/very/long/path/that/keeps/going/and/going/until/it/cannot/fit/on/a/phone');
  await expectCompletePage(page);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});
