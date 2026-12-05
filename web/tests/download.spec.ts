import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { expect, test } from '@playwright/test';
import { latestMacosDownload, macosAssetDownload } from '../worker/macos-download';

test.use({ javaScriptEnabled: false });

const releasesUrl = 'https://github.com/shubho0908/meridian/releases';
const releasesApi = 'https://api.github.com/repos/shubho0908/meridian/releases';
const assetCdn = 'https://release-assets.githubusercontent.com';
const filename = 'Meridian-macOS-universal.dmg';
const token = 'test-download-credential';
const dmgBytes = 'DMG bytes\n';
const assetCache = 'public, max-age=86400, stale-if-error=86400';
const asset = { name: filename, state: 'uploaded', size: 10, content_type: 'application/octet-stream' };

type Lookup = { url: string; authorization: string | null; cache: string | undefined; accept: string | null; method: string };

function release(id: number, day: string, overrides = {}) {
  return {
    id,
    tag_name: `v0.1.0-preview.${id}`,
    published_at: `2026-12-${day}T00:00:00Z`,
    draft: false,
    prerelease: true,
    assets: [{ ...asset, id: id * 100 }],
    ...overrides,
  };
}

function assetPath(id: number) {
  return `/download/macos/assets/${id}/${filename}`;
}

test('download links stream a fresh private DMG without JavaScript or a redeploy', async ({ page, baseURL }) => {
  const lookups: Lookup[] = [];
  const resolutions: { status: number; location: string | null; cache: string | null }[] = [];
  const artifacts: { status: number; cache: string | null }[] = [];
  let current = release(3, '03');
  const lookup: typeof fetch = async (input, init) => {
    const url = new URL(String(input));
    const headers = new Headers(init?.headers);
    const accept = headers.get('Accept');
    lookups.push({
      url: url.href,
      authorization: headers.get('Authorization'),
      cache: init?.cache,
      accept,
      method: init?.method ?? 'GET',
    });
    if (url.href.startsWith(`${releasesApi}/assets/`)) {
      const id = Number(url.pathname.split('/').at(-1));
      if (accept === 'application/vnd.github+json') return Response.json({ ...asset, id });
      return new Response(null, { status: 302, headers: { Location: `${assetCdn}/github-production-release-asset/${id}` } });
    }
    if (url.origin === assetCdn) {
      return new Response(dmgBytes, {
        headers: { 'Content-Type': 'application/octet-stream', 'Content-Length': String(dmgBytes.length), 'Accept-Ranges': 'bytes' },
      });
    }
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
      if (request.url === '/download/macos' || request.url?.startsWith('/download/macos/')) {
        const download = request.url === '/download/macos'
          ? await latestMacosDownload(token, lookup)
          : await macosAssetDownload(request.url, token, request.method as 'GET' | 'HEAD', lookup);
        if (request.url === '/download/macos') {
          resolutions.push({ status: download.status, location: download.headers.get('Location'), cache: download.headers.get('Cache-Control') });
        } else {
          artifacts.push({ status: download.status, cache: download.headers.get('Cache-Control') });
        }
        response.writeHead(download.status, Object.fromEntries(download.headers))
          .end(Buffer.from(await download.arrayBuffer()));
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
      expect(download.url()).toBe(`${origin}${assetPath(id * 100)}`);
      expect(download.suggestedFilename()).toBe(filename);
      expect(await download.failure()).toBeNull();
      expect(await readFile(await download.path(), 'utf8')).toBe(dmgBytes);
      expect(resolutions.at(-1)).toEqual({ status: 302, location: assetPath(id * 100), cache: 'private, no-store' });
      expect(artifacts.at(-1)).toEqual({ status: 200, cache: assetCache });
    }
    const assetIds = [300, 1000, 1100];
    expect(lookups.filter(({ url }) => url.includes('?per_page=100&page='))).toEqual([1, 2, 1, 2, 1, 2].map((pageNumber) => ({
      url: `${releasesApi}?per_page=100&page=${pageNumber}`,
      authorization: `Bearer ${token}`,
      cache: 'no-store',
      accept: 'application/vnd.github+json',
      method: 'GET',
    })));
    expect(lookups.filter(({ url, accept }) => url.startsWith(`${releasesApi}/assets/`) && accept === 'application/vnd.github+json')).toEqual(assetIds.map((id) => ({
      url: `${releasesApi}/assets/${id}`,
      authorization: `Bearer ${token}`,
      cache: 'no-store',
      accept: 'application/vnd.github+json',
      method: 'GET',
    })));
    expect(lookups.filter(({ url, accept }) => url.startsWith(`${releasesApi}/assets/`) && accept === 'application/octet-stream')).toEqual(assetIds.map((id) => ({
      url: `${releasesApi}/assets/${id}`,
      authorization: `Bearer ${token}`,
      cache: 'no-store',
      accept: 'application/octet-stream',
      method: 'GET',
    })));
    expect(lookups.filter(({ url }) => url.startsWith(assetCdn))).toEqual(assetIds.map((id) => ({
      url: `${assetCdn}/github-production-release-asset/${id}`,
      authorization: null,
      cache: 'no-store',
      accept: 'application/octet-stream',
      method: 'GET',
    })));
  } finally {
    server.close();
  }
});

test('HEAD receives immutable artifact metadata without a body and direct binary responses work', async () => {
  const methods: string[] = [];
  const lookup: typeof fetch = async (input, init) => {
    const accept = new Headers(init?.headers).get('Accept');
    if (accept === 'application/vnd.github+json') return Response.json({ ...asset, id: 100 });
    methods.push(init?.method ?? 'GET');
    return new Response(null, {
      status: 200,
      headers: { 'Content-Type': 'application/octet-stream', 'Content-Length': String(dmgBytes.length), 'Accept-Ranges': 'bytes' },
    });
  };
  const response = await macosAssetDownload(assetPath(100), token, 'HEAD', lookup);
  expect(response.status).toBe(200);
  expect(response.headers.get('Cache-Control')).toBe(assetCache);
  expect(response.headers.get('Content-Length')).toBe(String(dmgBytes.length));
  expect(response.headers.get('Content-Disposition')).toBe(`attachment; filename="${filename}"`);
  expect(methods).toEqual(['HEAD']);
  expect(await response.text()).toBe('');
});

test('rejects malformed or non-DMG asset paths without exposing other private assets', async () => {
  const mustNotFetch: typeof fetch = () => { throw Error('must not fetch'); };
  for (const path of [
    '/download/macos',
    '/download/macos/assets/0/file.dmg',
    `/download/macos/assets/01/${filename}`,
    `/download/macos/assets/100/${filename}.sha256`,
    `/download/macos/assets/999999999999999999999/${filename}`,
  ]) {
    expect((await macosAssetDownload(path, token, 'GET', mustNotFetch)).status).toBe(404);
  }
  const lookup: typeof fetch = async (_input, init) => {
    if (new Headers(init?.headers).get('Accept') === 'application/vnd.github+json') {
      return Response.json({ ...asset, id: 100, name: `${filename}.sha256` });
    }
    throw Error('must not fetch the wrong asset binary');
  };
  expect((await macosAssetDownload(assetPath(100), token, 'GET', lookup)).status).toBe(404);
});

test('shows the releases fallback if there is no verified latest download', async () => {
  for (const response of [
    await latestMacosDownload(undefined, () => { throw Error('must not fetch without a token'); }),
    await latestMacosDownload(token, async () => Response.json([release(1, '01', { assets: [] })])),
    await latestMacosDownload(token, async (url) => new URL(String(url)).searchParams.get('page') === '1'
      ? Response.json([release(1, '01')], { headers: { Link: '<page-two>; rel="next"' } })
      : new Response(null, { status: 429 })),
    await latestMacosDownload(token, async () => { throw Error('network unavailable'); }),
  ]) {
    expect(response.status).toBe(503);
    expect(response.headers.get('Location')).toBeNull();
    expect(response.headers.get('Cache-Control')).toContain('no-store');
    expect(await response.text()).toContain(`href="${releasesUrl}"`);
  }
});

test('the Worker routes downloads without exposing the rest of the site to the handler', async ({ request }) => {
  const download = await request.get('/download/macos');
  expect(download.status()).toBe(503);
  expect(download.headers()['cache-control']).toBe('private, no-store');
  expect(await download.text()).toContain(`href="${releasesUrl}"`);

  const unsupported = await request.post('/download/macos');
  expect(unsupported.status()).toBe(405);
  expect(unsupported.headers()['allow']).toBe('GET, HEAD');

  expect((await request.get(assetPath(100))).status()).toBe(503);
  expect((await request.get('/download/macos/assets/not-a-number/file')).status()).toBe(404);
  expect((await request.get('/not-a-meridian-page')).status()).toBe(404);
});
