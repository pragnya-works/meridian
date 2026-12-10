import { readFileSync } from 'node:fs';
import { expect, test, type APIRequestContext } from '@playwright/test';

const fakeConfig = JSON.parse(readFileSync(new URL('../.wrangler/fake-linear.json', import.meta.url), 'utf8')) as { port: number; adminToken: string };
const fakeBase = `http://127.0.0.1:${fakeConfig.port}`;
const meridianProjectId = (JSON.parse(readFileSync(new URL('../wrangler.jsonc', import.meta.url), 'utf8')) as { vars: { LINEAR_PROJECT_ID: string } }).vars.LINEAR_PROJECT_ID;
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
  return response.json() as Promise<{ issues: { id: string; state: string; title: string }[]; requests: { operation: string; projectId?: string; project?: string }[] }>;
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
  expect(JSON.stringify(payload)).not.toContain('Another project billing page');
  const syncReads = (await fakeState(request)).requests.filter((entry) => entry.operation === 'ChangelogIssues');
  expect(syncReads.length).toBeGreaterThan(0);
  for (const read of syncReads) expect(read).toMatchObject({ projectId: meridianProjectId, project: meridianProjectId });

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

test('a sync that sees another Linear project fails and keeps the published Meridian snapshot', async ({ request }) => {
  const published = await (await request.get('/api/changelog')).json();
  expect(published.items).toHaveLength(5);

  for (const fault of ['/ignore-project-filter', '/rename-project']) {
    expect((await request.post(`${fakeBase}/reset`)).ok()).toBe(true);
    expect((await request.post(`${fakeBase}${fault}`)).ok()).toBe(true);
    const sync = await request.post('/api/changelog/sync', { headers: owner });
    expect(sync.status(), fault).toBe(502);
    expect((await sync.json()).error.code, fault).toBe('linear_wrong_project');
    const served = await (await request.get('/api/changelog')).json();
    expect(served, fault).toEqual(published);
    expect(JSON.stringify(served), fault).not.toContain('Another project billing page');
  }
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

test('chapter heads summarise progress and rows state their lane, date, and priority', async ({ page }) => {
  const snapshot = page.waitForResponse((response) => new URL(response.url()).pathname === '/api/changelog');
  await page.goto('/changelog/');
  const { generatedAt } = await (await snapshot).json() as { generatedAt: string };

  const sync = page.locator('.changelog-sync');
  await expect(sync).toContainText('Synced from Linear');
  await expect(sync.locator('time')).toHaveAttribute('datetime', generatedAt);

  const phase = page.getByRole('region', { name: 'Phase 1: Complete coding workspace' });
  await expect(phase.getByRole('heading', { level: 2 })).toHaveText(/^Phase 1:\s?Complete coding workspace$/);
  // The caption is the one accessible statement of progress; the meter draws it once per item and stays out of the accessibility tree.
  const phaseMeter = phase.locator('.chapter-meter');
  await expect(phaseMeter).toBeVisible();
  await expect(phaseMeter).toHaveAttribute('aria-hidden', 'true');
  await expect(phaseMeter.locator('span')).toHaveCount(4);
  await expect(phaseMeter.locator('[data-lane="shipped"]')).toHaveCount(0);
  await expect(phase.getByRole('img')).toHaveCount(0);
  await expect(phase.locator('.chapter-caption')).toHaveText('0 of 4 shipped');
  await expect(phase.locator('.chapter-caption')).not.toHaveAttribute('aria-hidden');

  const shipped = page.getByRole('region', { name: 'Preview foundations' });
  const shippedMeter = shipped.locator('.chapter-meter');
  await expect(shippedMeter).toBeVisible();
  await expect(shippedMeter).toHaveAttribute('aria-hidden', 'true');
  await expect(shippedMeter.locator('span')).toHaveCount(1);
  await expect(shippedMeter.locator('[data-lane="shipped"]')).toHaveCount(1);
  const complete = shipped.locator('.chapter-caption');
  await expect(complete).toHaveText(/^Complete · Dec 1(, 2026)?$/);
  await expect(complete.locator('time')).toHaveAttribute('datetime', '2026-12-01T10:00:00.000Z');

  const row = (title: string) => page.locator('.release-item', { has: page.getByRole('heading', { name: title, level: 3 }) });
  const approvals = row('Command approval controls');
  await expect(approvals).toHaveAttribute('data-lane', 'shipped');
  await expect(approvals.locator('.release-status')).toHaveText(/^Shipped Dec 1(, 2026)?$/);
  await expect(approvals.locator('.release-status time')).toHaveAttribute('datetime', '2026-12-01T10:00:00.000Z');
  await expect(approvals.locator('.release-priority')).toHaveCount(0);
  await expect(approvals).not.toContainText('High');

  for (const [title, priority] of [
    ['Integrated PTY terminal', 'High'],
    ['Git operations and pull request lifecycle', 'High'],
    ['Conversation and filesystem rewind', 'Medium'],
    ['Worktree lifecycle scripts', 'Medium'],
  ]) {
    const planned = row(title);
    await expect(planned.locator('.release-status')).toHaveText('Planned');
    await expect(planned.locator('.release-priority')).toHaveText(priority);
  }
});

test('a failed sync shows the API error and recovers on Try again', async ({ page }) => {
  let failing = true;
  let failures = 0;
  let thirdFailure!: () => void;
  const thirdFailureServed = new Promise<void>((resolve) => { thirdFailure = resolve; });
  await page.route('**/api/changelog', async (route) => {
    if (!failing) return route.fallback();
    failures += 1;
    await route.fulfill({ status: 503, json: { error: { code: 'linear_unavailable', message: 'Linear did not respond.' } } });
    if (failures === 3) thirdFailure();
  });

  await page.goto('/changelog/');
  // The query retries 5xx responses twice with its default 1s and 2s backoff before it reports the error,
  // so wait for the third response itself instead of raising the assertion timeout over the backoff.
  await thirdFailureServed;
  const heading = page.getByRole('heading', { name: 'The roadmap could not sync.', level: 2 });
  await expect(heading).toBeVisible();
  await expect(page.getByText('Linear did not respond.')).toBeVisible();
  expect(failures).toBe(3);
  await expect(page.locator('.release-item')).toHaveCount(0);

  failing = false;
  await page.getByRole('button', { name: 'Try again' }).click();
  await expect(page.getByRole('heading', { name: 'Integrated PTY terminal' })).toBeVisible();
  await expect(page.locator('.release-item')).toHaveCount(5);
  await expect(heading).toHaveCount(0);
  expect(failures).toBe(3);
});

test('the changelog fits a narrow phone without horizontal scrolling', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 800 });
  await page.goto('/changelog/');
  for (const title of ['Integrated PTY terminal', 'Git operations and pull request lifecycle', 'Command approval controls']) {
    await expect(page.getByRole('heading', { name: title, level: 3 })).toBeVisible();
  }
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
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
