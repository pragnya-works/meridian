import { expect, test } from '@playwright/test';

for (const width of [320, 390, 540, 768, 900, 901, 1024, 1440, 1920]) {
  test(`the landing page fits at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    const errors: string[] = [];
    const failedAssets: string[] = [];
    page.on('pageerror', (error) => errors.push(error.message));
    page.on('console', (message) => {
      if (message.type() === 'error') errors.push(message.text());
    });
    page.on('response', (response) => {
      if (response.status() >= 400) failedAssets.push(response.url());
    });
    await page.goto('/');
    const title = page.getByRole('heading', { level: 1 });
    await expect(title).toHaveText('One place for your coding agents.');
    await expect(page.getByRole('navigation', { name: 'Main navigation' })).toBeVisible();
    await expect(page.getByRole('tablist')).toHaveAttribute('aria-orientation', width > 640 ? 'vertical' : 'horizontal');
    await page.evaluate(() => document.fonts.ready);
    const layout = await page.locator('h1').evaluate((heading) => {
      const lines = [heading.firstChild, heading.querySelector('em')?.firstChild].map((node) => {
        const range = document.createRange();
        range.selectNodeContents(node!);
        return range.getClientRects().length;
      });
      return {
        documentWidth: document.documentElement.scrollWidth,
        titleLines: lines.reduce((total, length) => total + length, 0),
        brokenImages: Array.from(document.images).filter((image) => !image.complete || image.naturalWidth === 0).length,
        newsreaderLoaded: document.fonts.check('italic 32px Newsreader'),
      };
    });
    expect(layout.documentWidth).toBe(width);
    expect(layout.titleLines).toBe(2);
    expect(layout.brokenImages).toBe(0);
    expect(layout.newsreaderLoaded).toBe(true);
    expect(errors).toEqual([]);
    expect(failedAssets).toEqual([]);
  });
}

test('links and the first example work without JavaScript', async ({ browser, baseURL }) => {
  const context = await browser.newContext({ javaScriptEnabled: false });
  try {
    const page = await context.newPage();
    await page.goto(baseURL!);
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
    await page.getByText('File changes', { exact: false }).click();
    await expect(page.getByText('src/middleware.rs')).toBeVisible();
    await page.getByRole('link', { name: 'Get the macOS preview' }).click();
    await expect(page).toHaveURL(/#download$/);
    await expect(page.getByRole('link', { name: 'Open GitHub Releases' })).toHaveAttribute('href', 'https://github.com/shubho0908/meridian/releases');
  } finally {
    await context.close();
  }
});

test('keyboard tabs follow the layout and preserve the expanded diff', async ({ page, browserName }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/');
  await page.keyboard.press(browserName === 'webkit' && process.platform === 'darwin' ? 'Alt+Tab' : 'Tab');
  await expect(page.getByRole('link', { name: 'Skip to content' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('main')).toBeFocused();
  const request = page.getByRole('tab', { name: 'Add request IDs' });
  const cache = page.getByRole('tab', { name: 'Choose a cache' });
  await page.getByText('File changes', { exact: false }).click();
  await expect(page.getByText('src/middleware.rs')).toBeVisible();
  await request.focus();
  await page.keyboard.press('ArrowDown');
  await expect(cache).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByText('Where should the search cache live?')).toBeVisible();
  await expect(page.getByText('src/middleware.rs')).toBeHidden();
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.getByRole('tablist')).toHaveAttribute('aria-orientation', 'horizontal');
  await page.keyboard.press('ArrowLeft');
  await expect(request).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByText('src/middleware.rs')).toBeVisible();
});

test('mobile navigation and accordion work repeatedly with reduced motion', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/');
  expect(await page.evaluate(() => document.getAnimations().length)).toBe(0);
  await page.getByRole('link', { name: 'How it works' }).click();
  await expect(page).toHaveURL(/#workflow$/);
  const question = page.getByRole('button', { name: 'Does local-first mean offline?' });
  const answer = page.getByText('No. Meridian runs agent processes', { exact: false });
  for (let repeat = 0; repeat < 3; repeat += 1) {
    await question.focus();
    await page.keyboard.press('Space');
    await expect(question).toHaveAttribute('aria-expanded', 'true');
    await expect(answer).toBeVisible();
    await page.keyboard.press('Space');
    await expect(question).toHaveAttribute('aria-expanded', 'false');
    await expect(answer).toBeHidden();
  }
});
