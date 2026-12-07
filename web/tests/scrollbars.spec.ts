import { expect, test, type Page } from '@playwright/test';

const visibleScrollbars = (page: Page) => page.evaluate(() =>
  [document.documentElement, ...document.querySelectorAll('*')]
    .filter((element) => getComputedStyle(element).scrollbarWidth !== 'none')
    .map((element) => element.tagName.toLowerCase() + (element.className ? `.${String(element.className).split(' ')[0]}` : '')));

for (const path of ['/', '/setup/', '/changelog/', '/missing-page']) {
  test(`${path} shows no scroll bars`, async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 600 });
    await page.goto(path);
    expect(await visibleScrollbars(page)).toEqual([]);
  });
}

test('scroll containers still scroll with their bars hidden', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 600 });
  await page.goto('/');
  const pageScrolled = page.evaluate(() => new Promise<number>((resolve) => {
    addEventListener('scroll', () => resolve(scrollY), { once: true });
  }));
  await page.mouse.wheel(0, 800);
  expect(await pageScrolled).toBeGreaterThan(0);

  const terminal = page.locator('.doctor-body');
  await terminal.scrollIntoViewIfNeeded();
  expect(await terminal.evaluate((element) => element.scrollWidth > element.clientWidth)).toBe(true);
  await terminal.hover();
  const terminalScrolled = terminal.evaluate((element) => new Promise<number>((resolve) => {
    element.addEventListener('scroll', () => resolve(element.scrollLeft), { once: true });
  }));
  await page.mouse.wheel(400, 0);
  expect(await terminalScrolled).toBeGreaterThan(0);
});
