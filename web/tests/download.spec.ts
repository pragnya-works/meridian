import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { expect, test } from '@playwright/test';
import { getPlatformProxy } from 'wrangler';
import { dmgKey, dmgName, latestKey, latestMacosDownload, latestMacosManifest, macosArtifactDownload, type DownloadBucket } from '../worker/macos-download';

test.use({ javaScriptEnabled: false });

const immutable = 'public, max-age=31536000, immutable';

type Bucket = DownloadBucket & {
  put(key: string, value: string, options?: { httpMetadata?: { contentType?: string } }): Promise<unknown>;
  delete(key: string): Promise<void>;
};

async function withBucket(run: (bucket: Bucket) => Promise<void>) {
  const proxy = await getPlatformProxy<{ DOWNLOADS: Bucket }>({ persist: false });
  try {
    await run(proxy.env.DOWNLOADS);
  } finally {
    await proxy.dispose();
  }
}

async function publish(bucket: Bucket, build: number, bytes = `DMG ${build}\n`) {
  const tag = `v0.1.0-preview.${build}`;
  await bucket.put(dmgKey(tag), bytes, { httpMetadata: { contentType: 'application/octet-stream' } });
  await bucket.put(latestKey, JSON.stringify({ tag, build }), { httpMetadata: { contentType: 'application/json' } });
  return { path: `/download/macos/${tag}/${dmgName}`, bytes };
}

function artifact(bucket: Bucket, path: string, init?: RequestInit) {
  return macosArtifactDownload(path, new Request(`https://meridian.test${path}`, init), bucket);
}

test('download links stream the newest R2 DMG without JavaScript, GitHub or a redeploy', async ({ page, baseURL }) => {
  await withBucket(async (bucket) => {
    const resolutions: { status: number; location: string | null; cache: string | null; robots: string | null }[] = [];
    const server = createServer(async (request, response) => {
      try {
        const url = request.url!;
        if (!url.startsWith('/download/macos')) {
          const site = await fetch(new URL(url, baseURL));
          response.writeHead(site.status, { 'Content-Type': site.headers.get('Content-Type') ?? '' }).end(Buffer.from(await site.arrayBuffer()));
          return;
        }
        const download = url === '/download/macos' ? await latestMacosDownload(bucket) : await artifact(bucket, url, { method: request.method });
        if (url === '/download/macos') {
          resolutions.push({ status: download.status, location: download.headers.get('Location'), cache: download.headers.get('Cache-Control'), robots: download.headers.get('X-Robots-Tag') });
        }
        response.writeHead(download.status, Object.fromEntries(download.headers)).end(Buffer.from(await download.arrayBuffer()));
      } catch {
        response.writeHead(500).end();
      }
    }).listen(0, '127.0.0.1');
    try {
      await once(server, 'listening');
      const address = server.address();
      if (!address || typeof address === 'string') throw Error('Missing test server address');
      const origin = `http://127.0.0.1:${address.port}`;
      for (const [path, link, build] of [
        ['/', 'Download for macOS', 3],
        ['/', 'Download .dmg', 10],
        ['/setup/', 'Download', 11],
      ] as const) {
        const published = await publish(bucket, build);
        await page.goto(new URL(path, origin).href);
        const [download] = await Promise.all([
          page.waitForEvent('download', { timeout: 8000 }),
          page.getByRole('link', { name: link, exact: true }).click(),
        ]);
        expect(download.url()).toBe(`${origin}${published.path}`);
        expect(download.suggestedFilename()).toBe(dmgName);
        expect(await download.failure()).toBeNull();
        expect(await readFile(await download.path(), 'utf8')).toBe(published.bytes);
        expect(resolutions.at(-1)).toEqual({ status: 302, location: published.path, cache: 'private, no-store', robots: 'noindex' });
      }
    } finally {
      server.close();
    }
  });
});

test('artifacts are immutable and support HEAD, ranges and revalidation', async () => {
  await withBucket(async (bucket) => {
    const { path, bytes } = await publish(bucket, 7, '0123456789');

    const full = await artifact(bucket, path);
    expect(full.status).toBe(200);
    expect(full.headers.get('Cache-Control')).toBe(immutable);
    expect(full.headers.get('X-Robots-Tag')).toBe('noindex');
    expect(full.headers.get('Content-Disposition')).toBe(`attachment; filename="${dmgName}"`);
    expect(full.headers.get('Content-Type')).toBe('application/x-apple-diskimage');
    expect(full.headers.get('Content-Length')).toBe(String(bytes.length));
    expect(full.headers.get('Accept-Ranges')).toBe('bytes');
    const etag = full.headers.get('ETag');
    expect(etag).toBeTruthy();
    expect(await full.text()).toBe(bytes);

    const head = await artifact(bucket, path, { method: 'HEAD' });
    expect(head.status).toBe(200);
    expect(head.headers.get('Content-Length')).toBe(String(bytes.length));
    expect(head.headers.get('ETag')).toBe(etag);
    expect(await head.text()).toBe('');

    for (const [range, body, contentRange] of [
      ['bytes=2-5', '2345', 'bytes 2-5/10'],
      ['bytes=7-', '789', 'bytes 7-9/10'],
      ['bytes=-3', '789', 'bytes 7-9/10'],
    ]) {
      const partial = await artifact(bucket, path, { headers: { Range: range } });
      expect(partial.status).toBe(206);
      expect(partial.headers.get('Content-Range')).toBe(contentRange);
      expect(partial.headers.get('Content-Length')).toBe(String(body.length));
      expect(await partial.text()).toBe(body);
    }

    const unsatisfiable = await artifact(bucket, path, { headers: { Range: 'bytes=50-60' } });
    expect(unsatisfiable.status).toBe(416);
    expect(unsatisfiable.headers.get('Content-Range')).toBe('bytes */10');

    const cached = await artifact(bucket, path, { headers: { 'If-None-Match': etag! } });
    expect(cached.status).toBe(304);
    expect(await cached.text()).toBe('');
  });
});

test('rejects malformed paths and missing builds without reaching other objects', async () => {
  await withBucket(async (bucket) => {
    await publish(bucket, 5);
    await bucket.put('macos/v0.1.0-preview.5/secret.txt', 'not a download');
    for (const path of [
      '/download/macos/assets/832690888/Meridian-macOS-universal.dmg',
      '/download/macos/v0.1.0-preview.5/secret.txt',
      `/download/macos/v0.1.0-preview.05/${dmgName}`,
      `/download/macos/../latest.json/${dmgName}`,
      `/download/macos/v0.1.0-preview.5/${dmgName}/extra`,
      `/download/macos/v0.1.0-preview.6/${dmgName}`,
    ]) {
      expect((await artifact(bucket, path)).status, path).toBe(404);
      expect((await artifact(bucket, path, { method: 'HEAD' })).status, path).toBe(404);
    }
  });
});

test('a missing or corrupt latest pointer shows an on-site retry page', async () => {
  await withBucket(async (bucket) => {
    for (const pointer of [undefined, 'not json', JSON.stringify({ tag: '../../etc' }), JSON.stringify({ build: 4 })]) {
      if (pointer === undefined) await bucket.delete(latestKey);
      else await bucket.put(latestKey, pointer);
      const response = await latestMacosDownload(bucket);
      expect(response.status).toBe(503);
      expect(response.headers.get('Location')).toBeNull();
      expect(response.headers.get('Cache-Control')).toBe('private, no-store');
      expect(response.headers.get('X-Robots-Tag')).toBe('noindex');
      expect(response.headers.get('Retry-After')).toBe('60');
      const page = await response.text();
      expect(page).toContain('href="/"');
      expect(page).not.toContain('github.com');
    }
  });
  const fail = () => Promise.reject<never>(Error('R2 unavailable'));
  const broken: DownloadBucket = { get: fail, head: fail };
  expect((await latestMacosDownload(broken)).status).toBe(503);
  expect((await macosArtifactDownload(`/download/macos/v0.1.0-preview.1/${dmgName}`, new Request('https://meridian.test/'), broken)).status).toBe(503);
});

test('the update manifest relays verbatim with no caching', async () => {
  await withBucket(async (bucket) => {
    const missing = await latestMacosManifest(bucket);
    expect(missing.status).toBe(404);

    // Byte-for-byte relay, whatever the schema grows into: the signature
    // inside is what authenticates the manifest, not the worker.
    const manifest = JSON.stringify({
      tag: 'v0.1.0-preview.9',
      build: 9,
      sha256: 'ab'.repeat(32),
      bytes: 12345678,
      signature: `${'A'.repeat(86)}==`,
      futureField: { nested: ['anything'] },
    });
    await bucket.put(latestKey, manifest, { httpMetadata: { contentType: 'application/json' } });
    const response = await latestMacosManifest(bucket);
    expect(response.status).toBe(200);
    expect(response.headers.get('Content-Type')).toBe('application/json');
    expect(response.headers.get('Cache-Control')).toBe('private, no-store');
    expect(response.headers.get('X-Robots-Tag')).toBe('noindex');
    expect(await response.text()).toBe(manifest);
  });
  const fail = () => Promise.reject<never>(Error('R2 unavailable'));
  const broken: DownloadBucket = { get: fail, head: fail };
  expect((await latestMacosManifest(broken)).status).toBe(503);
});

test('the Worker routes downloads without exposing the rest of the site to the handler', async ({ request }) => {
  const download = await request.get('/download/macos', { maxRedirects: 0 });
  expect(download.status()).toBe(503);
  expect(download.headers()['cache-control']).toBe('private, no-store');
  expect(download.headers()['x-robots-tag']).toBe('noindex');
  expect(await download.text()).toContain('href="/"');

  const unsupported = await request.post('/download/macos');
  expect(unsupported.status()).toBe(405);
  expect(unsupported.headers()['allow']).toBe('GET, HEAD');

  const manifest = await request.get('/download/macos/latest.json');
  expect([200, 404]).toContain(manifest.status());
  expect(manifest.headers()['cache-control']).toBe('private, no-store');

  expect((await request.get(`/download/macos/v0.1.0-preview.1/${dmgName}`)).status()).toBe(404);
  expect((await request.get('/download/macos/assets/not-a-number/file')).status()).toBe(404);
  expect((await request.get('/not-a-meridian-page')).status()).toBe(404);
});
