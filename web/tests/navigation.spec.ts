import { expect, test, type Page } from '@playwright/test';

const shareTags = (page: Page) => page.evaluate(() => ({
  title: document.title,
  jsonld: document.getElementById('site-jsonld')?.textContent ?? '',
  tags: [...document.head.querySelectorAll('link[rel="canonical"], meta[name="description"], meta[property^="og:"], meta[name^="twitter:"]')]
    .map((tag) => `${tag.getAttribute('rel') ?? tag.getAttribute('name') ?? tag.getAttribute('property')}=${tag.getAttribute('href') ?? tag.getAttribute('content')}`)
    .sort(),
}));

test('in-place navigation leaves the head each page serves', async ({ page }) => {
  await page.goto('/setup/');
  const setup = await shareTags(page);
  await page.goto('/');
  const landing = await shareTags(page);
  expect(setup).not.toEqual(landing);

  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('link', { name: 'Setup guide' }).click();
  await expect(page).toHaveURL('/setup/');
  expect(await shareTags(page)).toEqual(setup);
  await page.getByRole('link', { name: 'Meridian, home' }).click();
  await expect(page).toHaveURL('/');
  expect(await shareTags(page)).toEqual(landing);
});

test('setup guide navigation makes no document request and restores history', async ({ page }) => {
  await page.goto('/#agents');
  const requests: string[] = [];
  const documents: string[] = [];
  page.on('request', (request) => {
    requests.push(request.url());
    if (request.isNavigationRequest()) documents.push(request.url());
  });
  const timeOrigin = await page.evaluate(() => performance.timeOrigin);

  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('link', { name: 'Setup guide' }).click();
  await expect(page).toHaveURL('/setup/');
  await expect(page.getByRole('heading', { name: 'Setup guide' })).toBeInViewport();
  expect(requests).toEqual([]);
  await expect(page.getByRole('main')).toBeFocused();
  await expect(page).toHaveTitle('Install the Meridian preview on macOS');

  await page.goBack();
  await expect(page).toHaveURL('/#agents');
  await expect(page.locator('#agents').getByRole('heading', { level: 2 })).toBeInViewport();
  await page.goForward();
  await expect(page).toHaveURL('/setup/');
  await expect(page.getByRole('heading', { name: 'Setup guide' })).toBeInViewport();

  await page.getByRole('link', { name: 'Go to the download' }).click();
  await expect(page).toHaveURL('/#download');
  await expect(page.getByRole('heading', { name: 'Get Meridian for macOS.' })).toBeInViewport();
  await expect(page.locator('#download')).toBeFocused();
  await expect(page).toHaveTitle('Meridian | a local workspace for coding agents on macOS');
  expect(documents).toEqual([]);
  expect(await page.evaluate(() => performance.timeOrigin)).toBe(timeOrigin);
});

test('a cold guide deep link can return to the landing page without reloading', async ({ page }) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(message.text());
  });
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/setup/#models');
  await expect(page.getByRole('heading', { name: 'Connect a custom model' })).toBeInViewport();
  const landingCode = () => page.evaluate(
    () => performance.getEntriesByType('resource').some(({ name }) => /\/app-[\w-]+\.js$/.test(name)),
  );
  expect(await landingCode()).toBe(false);
  const timeOrigin = await page.evaluate(() => performance.timeOrigin);
  await page.getByRole('link', { name: 'Meridian, home' }).click();
  await expect(page).toHaveURL('/');
  await expect(page.getByRole('heading', { level: 1 })).toBeInViewport();
  expect(await landingCode()).toBe(true);
  await page.goBack();
  await expect(page).toHaveURL('/setup/#models');
  await expect(page.getByRole('heading', { name: 'Connect a custom model' })).toBeInViewport();
  expect(await page.evaluate(() => performance.timeOrigin)).toBe(timeOrigin);
  expect(errors).toEqual([]);
});

test('mobile guide links land on the right section without reloading', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/');
  const timeOrigin = await page.evaluate(() => performance.timeOrigin);

  await page.getByRole('link', { name: 'Agent setup guide' }).click();
  await expect(page).toHaveURL('/setup/#agents');
  await expect(page.getByRole('heading', { name: 'Set up an agent' })).toBeInViewport();
  await expect(page.locator('#agents')).toBeFocused();

  await page.getByRole('link', { name: 'View the agent presets and install commands' }).click();
  await expect(page).toHaveURL('/#agents');
  await page.getByRole('button', { name: 'Menu' }).click();
  await page.getByRole('navigation', { name: 'Main navigation' }).getByRole('link', { name: 'Setup guide' }).click();
  await expect(page).toHaveURL('/setup/');
  await expect(page.getByRole('heading', { name: 'Setup guide' })).toBeInViewport();
  expect(await page.evaluate(() => performance.timeOrigin)).toBe(timeOrigin);
});
