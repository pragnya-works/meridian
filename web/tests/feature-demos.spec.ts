import { expect, test } from '@playwright/test';
import { unexpectedTextFonts } from './text-fonts';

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
