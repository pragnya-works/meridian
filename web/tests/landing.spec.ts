import { expect, test } from '@playwright/test';
import { unexpectedTextFonts } from './text-fonts';

const repo = 'https://github.com/pragnya-works/meridian';

for (const width of [320, 390, 490, 492, 540, 640, 720, 721, 768, 810, 899, 900, 901, 1024, 1440, 1920]) {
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
    const hero = page.getByRole('region', { name: 'One place for your coding agents.' });
    await expect(title).toHaveText('One place for your coding agents.');
    await expect(hero.getByRole('link', { name: 'Download for macOS' })).toBeInViewport();
    await expect(hero.locator('.film-window')).toBeInViewport();
    await expect(page.getByRole('banner').getByRole('group', { name: 'Filter feature demos' })).toHaveCount(0);

    if (width <= 900) await expect(page.getByRole('button', { name: 'Menu' })).toBeVisible();
    else await expect(page.getByRole('navigation', { name: 'Main navigation' })).toBeVisible();

    await page.evaluate(() => document.fonts.ready);
    const layout = await title.evaluate((heading) => {
      const lines = [...heading.childNodes].map((node) => {
        const range = document.createRange();
        range.selectNodeContents(node);
        return range.getClientRects().length;
      });
      return {
        documentWidth: document.documentElement.scrollWidth,
        titleLines: lines.reduce((total, count) => total + count, 0),
        titleFont: getComputedStyle(heading).fontFamily,
        newsreaderLoaded: [...document.fonts].some((font) => font.family === 'Newsreader' && font.status === 'loaded'),
      };
    });
    expect(layout.documentWidth).toBe(width);
    expect(layout.titleLines).toBe(2);
    expect(layout.titleFont.split(',')[0]).toBe('Newsreader');
    expect(layout.newsreaderLoaded).toBe(true);
    const filmLayout = await hero.locator('.film-window').evaluate((window) => {
      const frame = window.getBoundingClientRect();
      const stage = window.closest('.film-stage')!.getBoundingClientRect();
      const view = window.closest('.film-view')!.getBoundingClientRect();
      const rail = window.closest('.film-stage')!.querySelector('.film-rail')!.getBoundingClientRect();
      const card = window.querySelector('.film-approval')!.getBoundingClientRect();
      const inside = (inner: DOMRect, outer: DOMRect) => inner.left >= outer.left - 0.5 && inner.right <= outer.right + 0.5
        && inner.top >= outer.top - 0.5 && inner.bottom <= outer.bottom + 0.5;
      return {
        frameError: Math.abs(frame.height - frame.width * 585 / 1040),
        stageRatio: stage.width / stage.height,
        railInStage: inside(rail, stage),
        subjectInView: inside(card, view),
      };
    });
    expect(filmLayout.frameError).toBeLessThan(0.5);
    expect(filmLayout.stageRatio).toBeCloseTo(width < 640 ? 4 / 3 : 16 / 9, 2);
    expect(filmLayout.railInStage).toBe(true);
    expect(filmLayout.subjectInView).toBe(true);
    await expect(hero.getByRole('list', { name: 'Demo chapters' }).getByRole('button')).toHaveCount(6);
    await expect(hero.getByRole('button', { name: 'Approve what runs' })).toHaveAttribute('aria-current', 'step');
    await page.getByRole('button', { name: 'All demos' }).click();
    await expect(page.locator('#features article')).toHaveCount(10);
    const demoBounds = await page.locator('.shot-media').evaluateAll((cards) =>
      cards.flatMap((card) => {
        const media = card.getBoundingClientRect();
        const stage = card.querySelector('.shot-stage > *')!.getBoundingClientRect();
        return stage.left < media.left - 1 || stage.right > media.right + 1
          || stage.top < media.top - 1 || stage.bottom > media.bottom + 1
          ? [card.closest('article')?.querySelector('h3')?.textContent]
          : [];
      }),
    );
    expect(demoBounds).toEqual([]);
    const headingFonts = await page.getByRole('heading').evaluateAll((headings) =>
      headings.flatMap((heading) =>
        [heading, ...heading.querySelectorAll('button')].map((element) => getComputedStyle(element).fontFamily.split(',')[0]),
      ),
    );
    expect([...new Set(headingFonts)]).toEqual(['Newsreader']);
    expect(await unexpectedTextFonts(page.locator('body'))).toEqual([]);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(width);
    expect(errors).toEqual([]);
    expect(failedAssets).toEqual([]);
  });
}

test('indexable copy avoids decorative AI-style punctuation', async ({ page, request }) => {
  const punctuation = /[\u2014\u2013\u2026\u00b7\u2212\u2018\u2019\u201c\u201d]/;
  for (const path of ['/', '/setup/']) {
    await page.goto(path);
    expect(await page.content()).not.toMatch(punctuation);
  }
  const notices = await request.get('/third-party-notices.txt');
  expect(notices.ok()).toBe(true);
  expect(await notices.text()).not.toMatch(punctuation);
});

test('the built page shows the hero, workspace, and downloads without JavaScript', async ({ browser, baseURL }) => {
  const context = await browser.newContext({ javaScriptEnabled: false });
  try {
    const page = await context.newPage();
    await page.goto(baseURL!);
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
    await page.getByRole('link', { name: 'See the workspace' }).click();
    await expect(page).toHaveURL(/#product-preview$/);
    await expect(page.locator('#product-preview .film-approval')).toBeInViewport();
    await expect(page.locator('#product-preview').getByRole('button', { name: 'Approve what runs' })).toHaveAttribute('aria-current', 'step');
    await expect(page.getByRole('link', { name: 'Download for macOS' })).toHaveAttribute('href', '/download/macos');
    await expect(page.getByRole('link', { name: 'Download .dmg' })).toHaveAttribute('href', '/download/macos');
    await expect(page.getByText('macOS 13 or later. Apple Silicon and Intel.')).toBeVisible();
    await expect(page.getByText('GitHub access', { exact: false })).toHaveCount(0);
    expect(await unexpectedTextFonts(page.locator('body'))).toEqual([]);
  } finally {
    await context.close();
  }
});

test.describe('public setup guide without JavaScript', () => {
  test.use({ javaScriptEnabled: false });

  for (const width of [320, 1440]) {
    test(`direct links and section navigation work at ${width}px`, async ({ page }) => {
      await page.setViewportSize({ width, height: 900 });
      const failedAssets: string[] = [];
      page.on('response', (response) => {
        if (response.status() >= 400) failedAssets.push(response.url());
      });
      const [response, fontResponse] = await Promise.all([
        page.goto('/setup/#models'),
        page.waitForResponse((asset) => /\/Newsreader-normal[^/]*\.woff2$/.test(asset.url())),
      ]);
      expect(response?.status()).toBe(200);
      expect(fontResponse.ok()).toBe(true);
      await expect(page.getByRole('heading', { name: 'Setup guide', level: 1 })).toBeVisible();
      await expect(page.getByRole('heading', { name: 'Connect a custom model' })).toBeInViewport();
      await expect(page.getByText('Download the DMG. The same installer runs on Apple Silicon and Intel Macs.')).toBeVisible();
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(width);
      expect(await unexpectedTextFonts(page.locator('body'))).toEqual([]);
      expect(failedAssets).toEqual([]);
      const source = page.getByRole('banner').getByRole('link', { name: 'Meridian on GitHub' });
      if (width < 420) await expect(source).toBeHidden();
      else await expect(source).toHaveAttribute('href', repo);

      const download = page.getByRole('banner').getByRole('link', { name: 'Download', exact: true });
      await expect(download).toBeInViewport();
      await expect(download).toHaveClass('btn btn-primary btn-pill header-download');
      await expect(download).toHaveAttribute('href', '/download/macos');
      await expect(download).not.toHaveAttribute('title');

      const sections = page.getByRole('navigation', { name: 'On this page' });
      for (const [link, anchor, title] of [
        ['Installation', 'install', 'Install Meridian'],
        ['Agent setup', 'agents', 'Set up an agent'],
        ['Standalone runtime', 'host', 'Run Meridian separately from the app'],
      ]) {
        await sections.getByRole('link', { name: link }).click();
        await expect(page).toHaveURL(`/setup/#${anchor}`);
        await expect(page.getByRole('heading', { name: title })).toBeInViewport();
      }
      await page.getByRole('link', { name: 'Go to the download' }).click();
      await expect(page).toHaveURL('/#download');
      await expect(page.getByRole('heading', { name: 'Get Meridian for macOS.' })).toBeInViewport();
    });
  }
});

test('landing page and dialog documentation links stay on-site', async ({ page }) => {
  await page.goto('/');
  await expect(page.getByRole('navigation', { name: 'Main navigation' }).getByRole('link', { name: 'Setup guide' })).toHaveAttribute('href', '/setup/');
  await expect(page.getByRole('navigation', { name: 'Footer navigation' }).getByRole('link', { name: 'Setup guide' })).toHaveAttribute('href', '/setup/');
  await expect(page.getByRole('link', { name: 'Agent setup guide' })).toHaveAttribute('href', '/setup/#agents');
  await expect(page.getByRole('link', { name: 'Read how to add a custom model' })).toHaveAttribute('href', '/setup/#models');
  await expect(page.getByRole('link', { name: 'Standalone runtime setup' })).toHaveAttribute('href', '/setup/#host');
  await expect(page.locator('a[href*="/blob/main/docs/"], a[href*="#supported-agents"]')).toHaveCount(0);

  await page.getByRole('button', { name: 'All demos' }).click();
  await page.getByRole('button', { name: 'Follow a run as it happens' }).click();
  const dialog = page.getByRole('dialog');
  const guide = dialog.getByRole('link', { name: 'Setup guide' });
  await expect(guide).not.toHaveAttribute('title');
  await guide.click();
  await expect(page).toHaveURL('/setup/');
  await expect(page.getByRole('heading', { name: 'Setup guide' })).toBeVisible();

  await page.setViewportSize({ width: 390, height: 844 });
  await page.getByRole('link', { name: 'Meridian, home' }).click();
  await page.getByRole('button', { name: 'Menu' }).click();
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('link', { name: 'Setup guide' }).click();
  await expect(page).toHaveURL('/setup/');
  await expect(page.getByRole('heading', { name: 'Setup guide' })).toBeInViewport();
});

test('mobile navigation, demo, and FAQ work repeatedly with reduced motion', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/');
  expect(await page.evaluate(() => document.getAnimations().length)).toBe(0);

  const menu = page.getByRole('button', { name: 'Menu' });
  const navigation = page.getByRole('navigation', { name: 'Main navigation' });
  await expect(navigation).toBeHidden();
  await menu.click();
  await expect(navigation).toBeVisible();
  await expect(navigation.getByRole('link', { name: 'Features' })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(menu).toBeFocused();
  await expect(navigation).toBeHidden();
  await menu.click();
  await navigation.getByRole('link', { name: 'Features' }).click();
  await expect(page).toHaveURL(/#features$/);
  await expect(menu).toHaveAttribute('aria-expanded', 'false');

  const media = page.locator('#features article .shot-media').first();
  await media.scrollIntoViewIfNeeded();
  const box = (await media.boundingBox())!;
  await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByRole('heading', { level: 2 })).toHaveText('Approve commands before they run');
  await dialog.getByRole('button', { name: 'Close' }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByRole('button', { name: 'Approve commands before they run' })).toBeFocused();

  await menu.click();
  await navigation.getByRole('link', { name: 'How it works' }).click();
  await expect(page).toHaveURL(/#workflow$/);
  const question = page.getByRole('button', { name: 'Does local-first mean offline?' });
  const answer = page.getByText('No. Meridian runs agent processes', { exact: false });
  for (let repeat = 0; repeat < 3; repeat += 1) {
    await question.press('Space');
    await expect(question).toHaveAttribute('aria-expanded', 'true');
    await expect(answer).toBeVisible();
    await question.press('Space');
    await expect(question).toHaveAttribute('aria-expanded', 'false');
    await expect(answer).toBeHidden();
  }
});

test('every page links the public source repository and nothing else on GitHub', async ({ page }) => {
  for (const path of ['/', '/setup/', '/changelog/']) {
    await page.goto(path);
    await expect(page.getByRole('banner').getByRole('link', { name: 'Meridian on GitHub' })).toHaveAttribute('href', repo);
    const hrefs = await page.locator('a[href*="github.com"]').evaluateAll((links) => links.map((link) => link.getAttribute('href')!));
    expect(hrefs.length, path).toBeGreaterThan(0);
    for (const href of hrefs) expect([repo, `${repo}/issues`, `${repo}/blob/main/LICENSE`], path).toContain(href);
  }

  await page.goto('/');
  await expect(page.locator('#download').getByRole('link', { name: 'View source' })).toHaveAttribute('href', repo);
  const footer = page.getByRole('navigation', { name: 'Footer navigation' });
  await expect(footer.getByRole('link', { name: 'GitHub', exact: true })).toHaveAttribute('href', repo);
  await expect(footer.getByRole('link', { name: 'MIT license' })).toHaveAttribute('href', `${repo}/blob/main/LICENSE`);
  await expect(footer.getByRole('link', { name: 'Report an issue' })).toHaveAttribute('href', `${repo}/issues`);
  await page.getByRole('button', { name: 'Is Meridian open source?' }).click();
  await expect(page.getByText('The source code is on GitHub under the MIT license.')).toBeVisible();

  await page.setViewportSize({ width: 320, height: 800 });
  await expect(page.getByRole('banner').getByRole('link', { name: 'Meridian on GitHub' })).toBeHidden();
  await expect(footer.getByRole('link', { name: 'GitHub', exact: true })).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
});
