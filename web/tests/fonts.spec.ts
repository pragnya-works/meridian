import { expect, test } from '@playwright/test';

const knownFamilies = ['Geist', 'Geist Mono', 'Newsreader', 'Menlo', 'Georgia', 'system-ui', 'sans-serif', 'serif', 'monospace'];

for (const path of ['/', '/setup/', '/changelog/', '/nope']) {
  test(`${path} names only loaded, installed or generic fonts`, async ({ page, browserName }) => {
    const known = new Set(browserName === 'webkit' ? [...knownFamilies, 'ui-monospace'] : knownFamilies);
    await page.goto(path);
    await page.locator('body').getByRole('link').first().waitFor();
    const families = await page.evaluate(() => {
      const stacks = new Set([getComputedStyle(document.documentElement).getPropertyValue('--mono')]);
      for (const element of document.querySelectorAll('*')) {
        stacks.add(getComputedStyle(element).fontFamily);
        for (const pseudo of ['::before', '::after']) stacks.add(getComputedStyle(element, pseudo).fontFamily);
      }
      return [...stacks].flatMap((stack) => stack.split(',')).map((name) => name.trim().replace(/^["']|["']$/g, '')).filter(Boolean);
    });
    expect([...new Set(families)].filter((name) => !known.has(name))).toEqual([]);
  });
}
