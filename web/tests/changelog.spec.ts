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
  const purge = await request.patch('/api/changelog/items/issue-terminal', {
    headers: owner,
    data: { title: 'Integrated PTY terminal' },
  });
  expect(purge.ok()).toBe(true);
}

async function fakeState(request: APIRequestContext) {
  const response = await request.get(`${fakeBase}/state`);
  expect(response.ok()).toBe(true);
  return response.json() as Promise<{ issues: { id: string; state: string; title: string }[]; requests: { operation: string }[] }>;
}

test.beforeEach(async ({ request }) => {
  await resetChangelog(request);
});

test('the changelog API exposes sanitized roadmap data, caches reads, and rejects bad writes', async ({ request }) => {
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
  expect(JSON.stringify(payload)).not.toContain('Canceled experiment');
  expect(JSON.stringify(payload)).not.toContain('Phase 1 — Complete coding workspace');

  const second = await request.get('/api/changelog');
  expect(second.headers()['x-meridian-cache']).toBe('hit');

  const unauthorized = await request.patch('/api/changelog/items/issue-terminal', { data: { lane: 'building' } });
  expect(unauthorized.status()).toBe(401);
  const syncRequestsBefore = (await fakeState(request)).requests.length;
  const unauthorizedSync = await request.post('/api/changelog/sync');
  expect(unauthorizedSync.status()).toBe(401);
  expect((await fakeState(request)).requests.length).toBe(syncRequestsBefore);
  const invalid = await request.post('/api/changelog/items', { headers: owner, data: { title: 'no', lane: 'planned', priority: 'none' } });
  expect(invalid.status()).toBe(400);
  const invalidLane = await request.post('/api/changelog/items', { headers: owner, data: { title: 'A real roadmap item', lane: 'later', priority: 'none' } });
  expect(invalidLane.status()).toBe(400);
  const invalidPriority = await request.post('/api/changelog/items', { headers: owner, data: { title: 'A real roadmap item', lane: 'planned', priority: 'whenever' } });
  expect(invalidPriority.status()).toBe(400);

  const moved = await request.patch('/api/changelog/items/issue-terminal', { headers: owner, data: { lane: 'building' } });
  expect(moved.status()).toBe(200);
  const third = await request.get('/api/changelog');
  expect(third.headers()['x-meridian-cache']).toBe('miss');
  const thirdPayload = await third.json();
  expect(thirdPayload.items.find((item: { identifier: string }) => item.identifier === 'PRA-47')?.lane).toBe('building');

  const duplicateInput = { title: 'MCP resource subscriptions', lane: 'planned', priority: 'high' };
  const created = await request.post('/api/changelog/items', { headers: owner, data: duplicateInput });
  expect(created.status()).toBe(201);
  const firstItem = (await created.json()).item;
  const retried = await request.post('/api/changelog/items', { headers: owner, data: duplicateInput });
  expect(retried.status()).toBe(201);
  expect((await retried.json()).item.id).toBe(firstItem.id);
});

test('the changelog page renders Linear leaves as an editorial release feed', async ({ page }) => {
  await page.goto('/changelog/');
  await expect(page.getByRole('heading', { name: 'What’s new in Meridian', level: 1 })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Manage' })).toHaveCount(0);

  const phase = page.getByRole('region', { name: 'Phase 1: Complete coding workspace' });
  const shipped = page.getByRole('region', { name: 'Preview foundations' });
  await expect(phase.getByRole('heading', { name: 'Integrated PTY terminal' })).toBeVisible();
  await expect(phase.getByRole('heading', { name: 'Git operations and pull request lifecycle' })).toBeVisible();
  await expect(phase.getByRole('heading', { name: 'Conversation and filesystem rewind' })).toBeVisible();
  await expect(phase.getByRole('heading', { name: 'Worktree lifecycle scripts' })).toBeVisible();
  await expect(shipped.getByRole('heading', { name: 'Command approval controls' })).toBeVisible();
  await expect(page.getByRole('navigation', { name: 'Changelog chapters' }).getByText('Phase 1', { exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Phase 1 — Complete coding workspace' })).toHaveCount(0);
  await expect(page.getByText('Canceled experiment')).toHaveCount(0);
  await expect(page.locator('.release-item')).toHaveCount(5);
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

test('an owner move renders optimistically and then lands in Linear', async ({ page, request }) => {
  await request.post(`${fakeBase}/hold`);
  await page.goto('/changelog/?owner');
  await page.getByRole('button', { name: 'Manage' }).click();
  await page.getByLabel('Owner key').fill(fakeConfig.adminToken);
  await page.getByRole('button', { name: 'Unlock' }).click();
  await expect(page.getByText('Owner mode', { exact: true })).toBeVisible();

  await page.getByLabel('Move Integrated PTY terminal').selectOption('building');
  const moved = page.locator('article').filter({ has: page.getByRole('heading', { name: 'Integrated PTY terminal' }) });
  await expect(moved.locator('.release-status')).toHaveText(/Building/);
  let state = await fakeState(request);
  expect(state.issues.find((issue) => issue.id === 'issue-terminal')?.state).toBe('state-todo');

  await request.post(`${fakeBase}/release`);
  await expect(moved.locator('.release-status')).toHaveText(/Building/);
  state = await fakeState(request);
  expect(state.issues.find((issue) => issue.id === 'issue-terminal')?.state).toBe('state-progress');
  expect(state.requests.some((entry) => entry.operation === 'ChangelogUpdateIssue')).toBe(true);
});

test('an owner can add a feature optimistically before Linear confirms it', async ({ page, request }) => {
  await request.post(`${fakeBase}/hold`);
  await page.goto('/changelog/?owner');
  await page.getByRole('button', { name: 'Manage' }).click();
  await page.getByLabel('Owner key').fill(fakeConfig.adminToken);
  await page.getByRole('button', { name: 'Unlock' }).click();
  await expect(page.getByText('Owner mode', { exact: true })).toBeVisible();

  await page.getByRole('button', { name: 'Add feature' }).click();
  await page.getByLabel('Feature').fill('MCP resource subscriptions');
  await page.getByLabel('Lane').selectOption('planned');
  await page.getByLabel('Priority').selectOption('high');
  await page.getByRole('button', { name: 'Add feature' }).click();

  const created = page.locator('article').filter({ has: page.getByRole('heading', { name: 'MCP resource subscriptions' }) });
  await expect(created).toBeVisible();
  await expect(created.locator('.release-status')).toHaveText(/Planned/);
  expect((await fakeState(request)).issues.some((issue) => issue.title === 'MCP resource subscriptions')).toBe(false);

  await request.post(`${fakeBase}/release`);
  await expect(created.getByText('PRA-91')).toBeVisible();
  await expect(created.getByRole('heading', { name: 'MCP resource subscriptions' })).toBeVisible();
});

test('a failed owner mutation rolls the optimistic card back', async ({ page, request }) => {
  await request.post(`${fakeBase}/fail-next`);
  await page.goto('/changelog/?owner');
  await page.getByRole('button', { name: 'Manage' }).click();
  await page.getByLabel('Owner key').fill(fakeConfig.adminToken);
  await page.getByRole('button', { name: 'Unlock' }).click();
  await expect(page.getByText('Owner mode', { exact: true })).toBeVisible();

  await page.getByLabel('Move Integrated PTY terminal').selectOption('building');
  await expect(page.getByText('Linear is unavailable. Try again in a moment.')).toBeVisible();
  const unchanged = page.locator('article').filter({ has: page.getByRole('heading', { name: 'Integrated PTY terminal' }) });
  await expect(unchanged.locator('.release-status')).toHaveText(/Planned/);
});
