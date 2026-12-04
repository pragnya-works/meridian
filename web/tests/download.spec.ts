import { once } from 'node:events';
import { createServer } from 'node:http';
import { expect, test } from '@playwright/test';
import { macosDownload } from '../worker/macos-download';

test.use({ javaScriptEnabled: false });

const releasesUrl = 'https://github.com/shubho0908/meridian/releases';
const filename = 'Meridian-macOS-universal.dmg';
const asset = { name: filename, state: 'uploaded', size: 10 };
const token = 'test-download-credential';

function release(id: number, day: string, overrides = {}) {
  return {
    id,
    tag_name: `v0.1.0-preview.${id}`,
    published_at: `2026-12-${day}T00:00:00Z`,
    draft: false,
    prerelease: true,
    assets: [asset],
    ...overrides,
  };
}

test('download links fetch a fresh DMG without JavaScript or a redeploy', async ({ page, baseURL }) => {
  const lookups: { url: string; authorization: string | null; cache: string | undefined }[] = [];
  const redirects: { status: number; target: string; cache: string | null }[] = [];
  let current = release(3, '03');
  const lookup: typeof fetch = async (input, init) => {
    const url = new URL(String(input));
    lookups.push({ url: url.href, authorization: new Headers(init?.headers).get('Authorization'), cache: init?.cache });
    if (url.searchParams.get('page') === '1') {
      return Response.json([
        release(7, '09', { draft: true }),
        release(6, '08', { assets: [{ ...asset, name: `${filename}.sha256` }] }),
        release(5, '07', { assets: [{ ...asset, state: 'new' }] }),
        release(4, '06', { assets: [{ ...asset, size: 0 }] }),
        release(9, '02', { prerelease: false }),
      ], { headers: { Link: `<${url.origin}${url.pathname}?per_page=100&page=2>; rel="next"` } });
    }
    return Response.json([current, release(8, '01')]);
  };
  const server = createServer(async (request, response) => {
    try {
      if (request.url === '/download/macos') {
        const redirect = await macosDownload(token, lookup);
        const location = redirect.headers.get('Location');
        const cache = redirect.headers.get('Cache-Control');
        if (!location || !cache) throw Error('Missing resolver redirect headers');
        redirects.push({ status: redirect.status, target: location, cache });
        // Serve the GitHub attachment locally while keeping the browser's HTTP redirect intact.
        response.writeHead(redirect.status, { Location: new URL(location).pathname, 'Cache-Control': cache }).end();
      } else if (request.url?.endsWith(`/${filename}`)) {
        response.writeHead(200, {
          'Content-Type': 'application/octet-stream',
          'Content-Disposition': `attachment; filename="${filename}"`,
        }).end('DMG bytes\n');
      } else {
        const assetResponse = await fetch(new URL(request.url!, baseURL));
        response.writeHead(assetResponse.status, { 'Content-Type': assetResponse.headers.get('Content-Type') ?? '' })
          .end(Buffer.from(await assetResponse.arrayBuffer()));
      }
    } catch {
      response.writeHead(500).end();
    }
  }).listen(0, '127.0.0.1');
  try {
    await once(server, 'listening');
    const address = server.address();
    if (!address || typeof address === 'string') throw Error('Missing test server address');
    const origin = `http://127.0.0.1:${address.port}`;
    for (const [path, link, id] of [
      ['/', 'Download for macOS', 3],
      ['/', 'Download .dmg', 10],
      ['/setup/', 'Download', 11],
    ] as const) {
      current = release(id, String(id).padStart(2, '0'));
      await page.goto(new URL(path, origin).href);
      const [download] = await Promise.all([
        page.waitForEvent('download', { timeout: 8000 }),
        page.getByRole('link', { name: link, exact: true }).click(),
      ]);
      const target = `${releasesUrl}/download/v0.1.0-preview.${id}/${filename}`;
      expect(redirects.at(-1)).toEqual({ status: 302, target, cache: 'private, no-store' });
      expect(download.url()).toBe(`${origin}${new URL(target).pathname}`);
      expect(download.suggestedFilename()).toBe(filename);
      expect(await download.failure()).toBeNull();
    }
    expect(lookups).toEqual([1, 2, 1, 2, 1, 2].map((pageNumber) => ({
      url: `https://api.github.com/repos/shubho0908/meridian/releases?per_page=100&page=${pageNumber}`,
      authorization: `Bearer ${token}`,
      cache: 'no-store',
    })));
  } finally {
    server.close();
  }
});

test('shows the releases fallback if there is no verified latest download', async () => {
  for (const response of [
    await macosDownload(undefined, () => { throw Error('must not fetch without a token'); }),
    await macosDownload(token, async () => Response.json([release(1, '01', { assets: [] })])),
    await macosDownload(token, async (url) => new URL(String(url)).searchParams.get('page') === '1'
      ? Response.json([release(1, '01')], { headers: { Link: '<page-two>; rel="next"' } })
      : new Response(null, { status: 429 })),
    await macosDownload(token, async () => { throw Error('network unavailable'); }),
  ]) {
    expect(response.status).toBe(503);
    expect(response.headers.get('Location')).toBeNull();
    expect(response.headers.get('Cache-Control')).toContain('no-store');
    expect(await response.text()).toContain(`href="${releasesUrl}"`);
  }
});

test('the Worker routes the download URL without exposing the rest of the site to the handler', async ({ request }) => {
  const download = await request.get('/download/macos');
  expect(download.status()).toBe(503);
  expect(download.headers()['cache-control']).toBe('private, no-store');
  expect(await download.text()).toContain(`href="${releasesUrl}"`);

  const unsupported = await request.post('/download/macos');
  expect(unsupported.status()).toBe(405);
  expect(unsupported.headers()['allow']).toBe('GET');

  const missing = await request.get('/not-a-meridian-page');
  expect(missing.status()).toBe(404);
});
