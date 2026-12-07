import { readFileSync } from 'node:fs';
import { expect, test, type APIRequestContext } from '@playwright/test';

const fakeConfig = JSON.parse(readFileSync(new URL('../.wrangler/fake-linear.json', import.meta.url), 'utf8')) as { port: number; adminToken: string };
const fakeBase = `http://127.0.0.1:${fakeConfig.port}`;
const owner = { Authorization: `Bearer ${fakeConfig.adminToken}` };

async function resetChangelog(request: APIRequestContext) {
  const reset = await request.post(`${fakeBase}/reset`);
  expect(reset.ok()).toBe(true);
  const sync = await request.post('/api/changelog/sync', { headers: owner });
  expect(sync.ok()).toBe(true);
}

async function fakeState(request: APIRequestContext) {
  const response = await request.get(`${fakeBase}/state`);
  expect(response.ok()).toBe(true);
  return response.json() as Promise<{ issues: { id: string; state: string; title: string }[]; requests: { operation: string }[] }>;
}

test.beforeEach(async ({ request }) => {
  await resetChangelog(request);
});

test('the changelog API exposes sanitized roadmap data, caches reads, and keeps writes closed', async ({ request }) => {
  const readsBefore = (await fakeState(request)).requests.filter((entry) => entry.operation === 'ChangelogIssues').length;
  const first = await request.get('/api/changelog');
  expect(first.status()).toBe(200);
  expect(first.headers()['x-meridian-cache']).toBe('miss');
  const readsAfterPublicGet = (await fakeState(request)).requests.filter((entry) => entry.operation === 'ChangelogIssues').length;
  expect(readsAfterPublicGet).toBe(readsBefore);
  const payload = await first.json();
  expect(payload.items).toHaveLength(5);
  expect(payload.items.map((item: { identifier: string }) => item.identifier)).toEqual(['PRA-47', 'PRA-48', 'PRA-49', 'PRA-50', 'PRA-41']);
  expect(payload.items.map((item: { lane: string }) => item.lane)).toEqual(['planned', 'planned', 'planned', 'planned', 'shipped']);
  expect(payload.items[0]).not.toHaveProperty('description');
  expect(payload.items[0]).not.toHaveProperty('stateName');
  expect(JSON.stringify(payload)).not.toContain('Canceled experiment');
  expect(JSON.stringify(payload)).not.toContain('Phase 1 — Complete coding workspace');

  const second = await request.get('/api/changelog');
  expect(second.headers()['x-meridian-cache']).toBe('hit');

  const syncRequestsBefore = (await fakeState(request)).requests.length;
  const unauthorizedSync = await request.post('/api/changelog/sync');
  expect(unauthorizedSync.status()).toBe(401);
  expect((await fakeState(request)).requests.length).toBe(syncRequestsBefore);

  const create = await request.post('/api/changelog/items', { headers: owner, data: { title: 'A real roadmap item', lane: 'planned', priority: 'none' } });
  expect(create.status()).toBe(404);
  const update = await request.patch('/api/changelog/items/issue-terminal', { headers: owner, data: { lane: 'building' } });
  expect(update.status()).toBe(404);
  expect((await fakeState(request)).requests.length).toBe(syncRequestsBefore);
});

test('the changelog page renders Linear leaves as a read-only release feed', async ({ page }) => {
  await page.goto('/changelog/');
  await expect(page.getByRole('heading', { name: 'What’s new in Meridian', level: 1 })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Manage' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Add feature' })).toHaveCount(0);

  const phase = page.getByRole('region', { name: 'Phase 1: Complete coding workspace' });
  const shipped = page.getByRole('region', { name: 'Preview foundations' });
  await expect(phase.getByRole('heading', { name: 'Integrated PTY terminal' })).toBeVisible();
  await expect(phase.getByRole('heading', { name: 'Git operations and pull request lifecycle' })).toBeVisible();
  await expect(phase.getByRole('heading', { name: 'Conversation and filesystem rewind' })).toBeVisible();
  await expect(phase.getByRole('heading', { name: 'Worktree lifecycle scripts' })).toBeVisible();
  await expect(shipped.getByRole('heading', { name: 'Command approval controls' })).toBeVisible();
  await expect(page.getByRole('navigation', { name: 'Changelog chapters' })).toHaveCount(0);
  await expect(page.getByRole('heading', { name: 'Phase 1 — Complete coding workspace' })).toHaveCount(0);
  await expect(page.getByText('Canceled experiment')).toHaveCount(0);
  await expect(page.locator('.release-item')).toHaveCount(5);

  await page.goto('/changelog/?owner');
  await expect(page.getByRole('button', { name: 'Manage' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Add feature' })).toHaveCount(0);
  await expect(page.getByLabel('Move Integrated PTY terminal')).toHaveCount(0);
  await expect(page.getByLabel('Rename Integrated PTY terminal')).toHaveCount(0);
});

test('TanStack Query reuses the cached roadmap across in-place navigation', async ({ page }) => {
  await page.goto('/changelog/');
  await expect(page.getByRole('heading', { name: 'Integrated PTY terminal' })).toBeVisible();

  let apiRequests = 0;
  page.on('request', (request) => {
    if (new URL(request.url()).pathname === '/api/changelog') apiRequests += 1;
  });
  const timeOrigin = await page.evaluate(() => performance.timeOrigin);
  await page.getByRole('link', { name: 'Product' }).click();
  await expect(page).toHaveURL('/');
  await expect(page.getByRole('heading', { level: 1 })).toBeInViewport();
  await page.goBack();
  await expect(page).toHaveURL('/changelog/');
  await expect(page.getByRole('heading', { name: 'Integrated PTY terminal' })).toBeVisible();
  expect(apiRequests).toBe(0);
  expect(await page.evaluate(() => performance.timeOrigin)).toBe(timeOrigin);
});
