import { expect, test, type Locator } from '@playwright/test';

const repo = 'https://github.com/pragnya-works/meridian';

async function unexpectedTextFonts(scope: Locator) {
  return scope.evaluate((root) => {
    const text = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    const unexpected = new Set<string>();
    for (let node = text.nextNode(); node; node = text.nextNode()) {
      const parent = node.parentElement;
      const content = node.textContent?.trim();
      if (!content || !parent?.getClientRects().length) continue;
      const family = getComputedStyle(parent).fontFamily.split(',')[0].replace(/["']/g, '').trim();
      if (!['Geist', 'Geist Mono', 'Newsreader'].includes(family)) unexpected.add(`${family}: ${content.slice(0, 40)}`);
    }
    return [...unexpected];
  });
}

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
    // The window keeps its proportions under the camera; the stage is 4:3 on phones.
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

test('the download artwork fades in from the copy seam', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/');
  const card = page.locator('.download-card');
  const art = page.locator('.download-art');
  await card.scrollIntoViewIfNeeded();
  const cardBox = await card.boundingBox();
  const artBox = await art.boundingBox();
  if (!cardBox || !artBox) throw new Error('The download card is not rendered');

  const initialFrame = await art.evaluate((element) => {
    const canvas = element as HTMLCanvasElement;
    const context = canvas.getContext('2d');
    if (!context) return 0;
    const pixels = context.getImageData(250, 150, 100, 100).data;
    let sum = 0;
    for (let index = 0; index < pixels.length; index += 1) sum = (sum + pixels[index] * (index + 1)) % 1000000007;
    return sum;
  });
  await page.waitForFunction((initial) => {
    const canvas = document.querySelector<HTMLCanvasElement>('.download-art');
    const context = canvas?.getContext('2d');
    if (!context) return false;
    const pixels = context.getImageData(250, 150, 100, 100).data;
    let sum = 0;
    for (let index = 0; index < pixels.length; index += 1) sum = (sum + pixels[index] * (index + 1)) % 1000000007;
    return sum !== initial;
  }, initialFrame);

  await page.mouse.move(artBox.x + 24, artBox.y + artBox.height / 2);
  await page.waitForFunction(() => {
    const canvas = document.querySelector<HTMLCanvasElement>('.download-art');
    const context = canvas?.getContext('2d');
    if (!canvas || !context) return false;
    const rect = canvas.getBoundingClientRect();
    const scale = canvas.width / rect.width;
    const pixels = context.getImageData(0, Math.round(110 * scale), Math.round(80 * scale), Math.round(180 * scale)).data;
    for (let index = 3; index < pixels.length; index += 4) {
      if (pixels[index] > 0) return true;
    }
    return false;
  });

  const screenshot = await card.screenshot();
  const metrics = await page.evaluate(async ({ image, cardWidth, cardHeight, artX, artCenterY }) => {
    const binary = atob(image);
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
    const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/png' }));
    const canvas = document.createElement('canvas');
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    const context = canvas.getContext('2d', { willReadFrequently: true });
    if (!context) throw new Error('Could not decode the download card screenshot');
    context.drawImage(bitmap, 0, 0);
    const pixels = context.getImageData(0, 0, canvas.width, canvas.height).data;
    const scaleX = bitmap.width / cardWidth;
    const scaleY = bitmap.height / cardHeight;
    const seamX = Math.round(artX * scaleX);
    const centerY = Math.round(artCenterY * scaleY);
    const rowInset = Math.round(80 * scaleY);
    const y0 = Math.max(0, centerY - rowInset);
    const y1 = Math.min(bitmap.height - 1, centerY + rowInset);
    const scan = (from: number, to: number) => {
      const x0 = Math.max(0, seamX + Math.round(from * scaleX));
      const x1 = Math.min(bitmap.width - 2, seamX + Math.round(to * scaleX));
      let total = 0;
      let count = 0;
      let maximum = 0;
      for (let y = y0; y <= y1; y += 1) {
        for (let x = x0; x <= x1; x += 1) {
          const left = (y * bitmap.width + x) * 4;
          const right = left + 4;
          const difference = Math.abs(pixels[left] - pixels[right])
            + Math.abs(pixels[left + 1] - pixels[right + 1])
            + Math.abs(pixels[left + 2] - pixels[right + 2]);
          total += difference;
          maximum = Math.max(maximum, difference);
          count += 1;
        }
      }
      return { mean: total / count, maximum };
    };
    return {
      copy: scan(-36, -1),
      seam: scan(0, 7),
      edge: scan(0, 23),
      middle: scan(24, 47),
      full: scan(72, 95),
    };
  }, {
    image: screenshot.toString('base64'),
    cardWidth: cardBox.width,
    cardHeight: cardBox.height,
    artX: artBox.x - cardBox.x,
    artCenterY: artBox.y + artBox.height / 2 - cardBox.y,
  });

  expect(metrics.seam.maximum).toBeLessThan(32);
  expect(metrics.edge.mean).toBeLessThan(metrics.copy.mean + 3);
  expect(metrics.middle.mean).toBeGreaterThan(metrics.edge.mean * 1.5);
  expect(metrics.full.mean).toBeGreaterThan(metrics.edge.mean * 1.5);
  expect(metrics.full.mean).toBeGreaterThan(metrics.copy.mean + 3);
});

async function seamMarkPose(art: Locator) {
  return art.evaluate((element) => {
    const canvas = element as HTMLCanvasElement;
    const context = canvas.getContext('2d');
    if (!context) throw new Error('The download artwork has no 2D context');
    const scale = canvas.width / canvas.getBoundingClientRect().width;
    const { width, height } = canvas;
    const pixels = context.getImageData(0, 0, width, height).data;
    const band = (from: number, to: number) => {
      let top = Infinity;
      let red = 0;
      let blue = 0;
      let count = 0;
      for (let y = 0; y < height; y += 1) {
        for (let x = Math.round(width / 2 + from * scale); x <= Math.round(width / 2 + to * scale); x += 1) {
          const index = (y * width + x) * 4;
          if (pixels[index + 3] < 220) continue;
          top = Math.min(top, y / scale);
          red += pixels[index];
          blue += pixels[index + 2];
          count += 1;
        }
      }
      return { top, tint: count ? (blue - red) / count : 0 };
    };
    const box = Math.min((width / scale) * 0.82, (height / scale) * 0.8);
    return { left: band(-40, -10), right: band(10, 40), rise: box * 0.099, state: canvas.dataset.state };
  });
}

test('the download artwork splits into the Seam mark when it comes into view', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/');
  const art = page.locator('.download-art');
  const closed = await seamMarkPose(art);
  expect(closed.state).toBeUndefined();
  expect(Math.abs(closed.right.top - closed.left.top)).toBeLessThan(closed.rise * 0.25);

  await art.scrollIntoViewIfNeeded();
  await expect(art).toHaveAttribute('data-state', 'settled', { timeout: 5000 });
  const settled = await seamMarkPose(art);
  expect(settled.left.top - settled.right.top).toBeGreaterThan(settled.rise * 0.7);
  expect(settled.left.top - settled.right.top).toBeLessThan(settled.rise * 1.3);
  expect(settled.right.tint).toBeGreaterThan(40);
  expect(Math.abs(settled.left.tint)).toBeLessThan(24);
});

test('with motion off the download artwork shows the settled Seam mark', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/');
  const art = page.locator('.download-art');
  await art.scrollIntoViewIfNeeded();
  await expect(art).toHaveAttribute('data-state', 'settled');
  const pose = await seamMarkPose(art);
  expect(pose.left.top - pose.right.top).toBeGreaterThan(pose.rise * 0.7);
});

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

test('feature filters and the demo dialog keep separate navigation scopes', async ({ page, browserName }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/');
  await page.keyboard.press(browserName === 'webkit' && process.platform === 'darwin' ? 'Alt+Tab' : 'Tab');
  await expect(page.getByRole('link', { name: 'Skip to content' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('main')).toBeFocused();

  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('link', { name: 'Features' }).click();
  await expect(page).toHaveURL(/#features$/);
  const gallery = page.locator('#features');
  const filters = gallery.getByRole('group', { name: 'Filter feature demos' });
  await expect(gallery.getByRole('article')).toHaveCount(3);
  await expect(filters.getByRole('button', { name: 'Highlights' })).toHaveAttribute('aria-pressed', 'true');
  await filters.getByRole('button', { name: 'Git', exact: true }).click();
  await expect(gallery.getByRole('article')).toHaveCount(2);
  const checkout = gallery.getByRole('button', { name: 'Give a thread its own checkout' });
  const dialog = page.getByRole('dialog');
  await checkout.press('Enter');
  await expect(dialog.getByRole('heading', { level: 2 })).toHaveText('Give a thread its own checkout');
  const recommendations = dialog.getByRole('region', { name: 'More from Meridian' });
  await expect(recommendations.getByRole('button')).toHaveText(['Review changes after a turn']);
  await expect(dialog.getByRole('button', { name: 'Close' })).toBeFocused();
  await page.keyboard.press('ArrowRight');
  await expect(dialog.getByRole('heading', { level: 2 })).toHaveText('Review changes after a turn');
  await expect(recommendations.getByRole('button')).toHaveText(['Give a thread its own checkout']);
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(checkout).toBeFocused();

  await expect(filters.getByRole('button', { name: 'Git', exact: true })).toHaveAttribute('aria-pressed', 'true');

  await filters.getByRole('button', { name: 'All demos' }).click();
  await expect(gallery.getByRole('article')).toHaveCount(10);
  await filters.getByRole('button', { name: 'Highlights' }).click();
  await expect(gallery.getByRole('article')).toHaveCount(3);
  expect(await page.evaluate(() => document.getAnimations().length)).toBe(0);
});

for (const width of [390, 1440]) {
  test(`animated filter switches leave the sticky header solid at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await page.goto('/');
    await page.evaluate(async () => {
      await document.fonts.ready;
      const heading = document.querySelector('#features-title')!;
      window.scrollTo(0, window.scrollY + heading.getBoundingClientRect().top - 16);
    });

    const header = page.getByRole('banner');
    const filters = page.getByRole('group', { name: 'Filter feature demos' });
    const cards = page.locator('#features article:not([hidden])');
    const sampleHeader = () => header.evaluate((element) => {
      const bounds = element.getBoundingClientRect();
      return {
        top: bounds.top,
        coversHeading: document.querySelector('#features-title')!.getBoundingClientRect().top < bounds.bottom,
        opaque: getComputedStyle(element).backgroundColor === getComputedStyle(document.documentElement).backgroundColor,
        frontmost: element.contains(document.elementFromPoint(2, bounds.height / 2)),
        pageSnapshot: document.getAnimations().some((animation) => {
          const effect = animation.effect;
          return effect instanceof KeyframeEffect && effect.pseudoElement?.startsWith('::view-transition');
        }),
      };
    });
    const expectedHeader = { top: 0, coversHeading: true, opaque: true, frontmost: true, pageSnapshot: false };

    // Register before clicking so the test observes an actual animated card entrance.
    const animatedCard = cards.filter({ has: page.getByRole('button', { name: 'Follow a run as it happens' }) });
    await page.evaluate(() => {
      document.querySelector<HTMLElement>('.feature-grid')!.addEventListener('animationstart', (event) => {
        if (event.animationName === 'shot-enter' && event.target instanceof HTMLElement) {
          event.target.setAttribute('data-test-entered', '');
        }
      });
    });
    const all = filters.getByRole('button', { name: 'All demos' });
    await all.click();
    await expect(animatedCard).toHaveAttribute('data-test-entered', '');
    expect(await sampleHeader()).toEqual(expectedHeader);

    for (const [name, count] of [['Runs', 2], ['Highlights', 3], ['All demos', 10], ['Runs', 2]] as const) {
      const button = filters.getByRole('button', { name, exact: true });
      await button.press('Space');
      await expect(button).toBeFocused();
      await expect(button).toHaveAttribute('aria-pressed', 'true');
      await expect(filters.locator('[aria-pressed="true"]')).toHaveCount(1);
      await expect(cards).toHaveCount(count);
      expect(await sampleHeader()).toEqual(expectedHeader);
    }

    if (width === 390) {
      const menu = header.getByRole('button', { name: 'Menu' });
      await menu.click();
      await expect(menu).toHaveAttribute('aria-expanded', 'true');
      await expect(header.getByRole('link', { name: 'Features' })).toBeFocused();
      await page.keyboard.press('Escape');
      await expect(menu).toBeFocused();
    }
    await cards.first().getByRole('button', { name: 'Follow a run as it happens' }).click();
    await expect(page.getByRole('dialog')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toBeHidden();
  });
}

for (const width of [320, 390, 900, 1440]) {
  test(`related demos have spacious, full-width rows at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    await page.goto('/');
    await page.getByRole('button', { name: 'All demos' }).click();
    const watch = page.getByRole('button', { name: 'Follow a run as it happens' });
    await watch.click();
    const dialog = page.getByRole('dialog');
    await page.keyboard.press('ArrowRight');
    await expect(dialog.getByRole('heading', { level: 2 })).toHaveText('Answer when the agent asks');

    const panel = dialog.getByRole('region', { name: 'More from Meridian' });
    const rows = panel.getByRole('button');
    await expect(rows).toHaveText([
      'Give a thread its own checkout',
      'Approve commands before they run',
      'Use Meridian from an MCP client',
      'Queue the next message',
    ]);
    await page.evaluate(() => document.fonts.ready);
    const layout = await panel.evaluate((section) => {
      const bounds = section.getBoundingClientRect();
      const buttons = [...section.querySelectorAll('button')];
      const rects = buttons.map((button) => button.getBoundingClientRect());
      const partsFit = buttons.every((button, index) => {
        const row = rects[index];
        const parts = [...button.children];
        const [icon, label, arrow] = parts.map((part) => part.getBoundingClientRect());
        return label.left - icon.right >= 10 && arrow.left - label.right >= 10
          && parts.every((part) => {
            const rect = part.getBoundingClientRect();
            return rect.left >= row.left && rect.right <= row.right
              && rect.top >= row.top && rect.bottom <= row.bottom
              && part.scrollWidth <= part.clientWidth + 1 && part.scrollHeight <= part.clientHeight + 1;
          });
      });
      return {
        heights: rects.map((rect) => rect.height),
        inOneColumn: rects.every((rect, index) => rect.left === bounds.left && rect.right === bounds.right
          && (index === 0 || rect.top >= rects[index - 1].bottom)),
        inViewport: bounds.left >= 0 && bounds.right <= document.documentElement.clientWidth,
        partsFit,
      };
    });
    expect(Math.min(...layout.heights)).toBeGreaterThanOrEqual(56);
    expect(layout.inOneColumn).toBe(true);
    expect(layout.inViewport).toBe(true);
    expect(layout.partsFit).toBe(true);

    const mcp = panel.getByRole('button', { name: 'Use Meridian from an MCP client' });
    await mcp.scrollIntoViewIfNeeded();
    if (width <= 390) await mcp.click();
    else await mcp.press('Enter');
    await expect(dialog.getByRole('heading', { level: 2 })).toHaveText('Use Meridian from an MCP client');
    await expect(dialog.getByRole('button', { name: 'Close' })).toBeFocused();
    expect(await dialog.evaluate((element) => element.scrollTop)).toBe(0);
    await expect(panel.getByRole('button', { name: 'Use Meridian from an MCP client' })).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
    await expect(watch).toBeFocused();
  });
}

test('feature demos disclose provider limits and what Meridian actually stores or exposes', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('button', { name: 'All demos' }).click();
  const gallery = page.locator('#features');
  const dialog = page.getByRole('dialog');
  const cases = [
    ['Follow a run as it happens', ['as Codex reports them', 'A limited tail, when reported', 'Saved in SQLite']],
    ['Approve commands before they run', ['permission requests from the agent', 'Shown when the agent offers it']],
    ['Give a thread its own checkout', ['committed HEAD', 'agents that support Plan mode']],
    ['Track the agent\'s plan', ['agents that support Plan mode']],
    ['Queue the next message', ['Steers a running Codex turn', 'Editable until claimed by the runtime']],
    ['Use Meridian from an MCP client', ['interrupt runs and edit or resume the queue', 'Eight, including run interruption and queue editing']],
  ] as const;
  for (const [title, disclosures] of cases) {
    await gallery.getByRole('button', { name: title, exact: true }).click();
    await expect(dialog.getByRole('heading', { name: title, exact: true })).toBeVisible();
    await expect(dialog.getByText('Illustrated demo', { exact: true })).toBeVisible();
    await expect(dialog.getByText('Universal DMG for macOS 13 or later.')).toBeVisible();
    for (const disclosure of disclosures) await expect(dialog).toContainText(disclosure);
    await expect(dialog.getByRole('link', { name: 'Get Meridian' })).toHaveAttribute('href', '/download/macos');
    if (title === 'Use Meridian from an MCP client') {
      await expect(dialog.getByRole('list', { name: 'MCP tools' }).getByRole('listitem')).toHaveText([
        'meridian_project_create', 'meridian_thread_create', 'meridian_thread_list', 'meridian_thread_read',
        'meridian_message_send', 'meridian_run_interrupt', 'meridian_queue_edit', 'meridian_queue_resume',
      ]);
    }
    expect(await unexpectedTextFonts(dialog)).toEqual([]);
    await dialog.getByRole('button', { name: 'Close' }).click();
    await expect(dialog).toBeHidden();
  }
  await expect(page.getByText('Their threads ask for approval unless you allow more.', { exact: false })).toBeVisible();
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

test('starting the hero camera keeps the first paint stable', async ({ page, browserName }) => {
  test.skip(browserName !== 'chromium', 'Layout Shift API is only available in Chromium');
  await page.setViewportSize({ width: 1350, height: 940 });

  // Let the prerendered poster paint before starting React, as on a cold load.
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
  // Record what every frame paints. The last requestAnimationFrame callback of a
  // frame runs after the film's own tick, so its sample is what the browser draws.
  await page.addInitScript(() => {
    const frames = new Map<number, FilmFrame>();
    Object.assign(window, { filmFrames: frames });
    const sample = (time: number) => {
      const world = document.querySelector('.film-world');
      const stage = world?.closest('.film-stage');
      if (!world || !stage) return;
      // The chapter fills, and the chapter label that replaces the titles on narrow stages.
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

  // Let the prerendered page paint before React starts, as on a slow connection.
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
  // Until the film takes over, neither the poster nor the poster's chapter progress shows.
  expect(before.filter((frame) => frame.opacity > 0 || frame.progress > 0)).toEqual([]);
  // Once it has, every frame is the opening chapter, fading in without a jump back.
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

test('active previews play in view and show a complete example with motion off', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/');
  await page.getByRole('link', { name: 'See the workspace' }).click();
  const film = page.locator('#product-preview');
  const stage = film.locator('.film-stage');
  await expect(stage).toHaveAttribute('data-live', 'true');
  const answer = film.getByRole('list', { name: 'Demo chapters' }).getByRole('button', { name: 'Answer its questions' });
  await answer.click();
  await expect(answer).toHaveAttribute('aria-current', 'step');
  await expect(film.locator('.film-question')).toBeVisible();
  await film.getByRole('button', { name: 'Pause demo' }).click();
  await expect(stage).toHaveAttribute('data-live', 'false');
  await film.getByRole('button', { name: 'Play demo' }).click();
  await expect(stage).toHaveAttribute('data-live', 'true');

  const doctor = page.locator('.doctor');
  await doctor.evaluate((terminal) => terminal.scrollIntoView({ block: 'center' }));
  await expect(stage).toHaveAttribute('data-live', 'false');
  await expect(doctor.locator('.doc-line.is-hidden').first()).toBeAttached();
  await expect(doctor.locator('.doc-line.is-hidden')).toHaveCount(0);
  await expect(doctor.locator('.doc-line').first()).toContainText('you@studio ~/fieldnotes-api % meridian doctor');

  await page.getByRole('button', { name: 'Models', exact: true }).click();
  await expect(page.locator('#features article:not([hidden])')).toHaveCount(1);
  await expect(page.getByRole('button', { name: 'Models', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await expect(page.locator('.shot-stage')).toHaveAttribute('data-live', 'false');
  await expect(doctor.locator('.doc-line.is-hidden')).toHaveCount(0);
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
