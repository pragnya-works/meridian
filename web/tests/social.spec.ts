import { expect, test } from '@playwright/test';

const site = 'https://meridian.shubhojeet.me';

/** Width and height from a baseline or progressive JPEG's start-of-frame marker. */
function jpegSize(bytes: Buffer) {
  for (let at = 2; at + 9 < bytes.length; at += 2 + bytes.readUInt16BE(at + 2)) {
    const marker = bytes[at + 1];
    if (marker === 0xc0 || marker === 0xc2) return { width: bytes.readUInt16BE(at + 7), height: bytes.readUInt16BE(at + 5) };
  }
  throw new Error('No JPEG frame header');
}

const pngSize = (bytes: Buffer) => ({ width: bytes.readUInt32BE(16), height: bytes.readUInt32BE(20) });

for (const path of ['/', '/setup/']) {
  test(`${path} shares a large card with the social image`, async ({ page, request }) => {
    await page.goto(path);
    const meta = (key: string) => page.locator(`meta[property="${key}"], meta[name="${key}"]`).getAttribute('content');

    expect(await page.locator('link[rel="canonical"]').getAttribute('href')).toBe(`${site}${path}`);
    expect(await meta('og:url')).toBe(`${site}${path}`);
    expect(await meta('twitter:card')).toBe('summary_large_image');
    for (const key of ['og:title', 'og:description', 'og:image:alt', 'twitter:title', 'twitter:description']) {
      expect(await meta(key), key).toBeTruthy();
    }
    const image = new URL((await meta('og:image'))!);
    expect(image.origin).toBe(site);
    expect(await meta('twitter:image')).toBe(image.href);

    const response = await request.get(image.pathname);
    expect(response.ok()).toBe(true);
    expect(response.headers()['content-type']).toBe(await meta('og:image:type'));
    const bytes = await response.body();
    expect(bytes.length).toBeLessThan(600_000);
    expect(jpegSize(bytes)).toEqual({ width: Number(await meta('og:image:width')), height: Number(await meta('og:image:height')) });

    const touch = await request.get((await page.locator('link[rel="apple-touch-icon"]').getAttribute('href'))!);
    expect(touch.headers()['content-type']).toBe('image/png');
    expect(pngSize(await touch.body())).toEqual({ width: 180, height: 180 });
  });
}

test('crawlers find both pages in the sitemap', async ({ request }) => {
  const robots = await request.get('/robots.txt');
  expect(robots.headers()['content-type']).toContain('text/plain');
  expect(await robots.text()).toContain(`Sitemap: ${site}/sitemap.xml`);

  const sitemap = await request.get('/sitemap.xml');
  expect(sitemap.headers()['content-type']).toContain('xml');
  const locations = [...(await sitemap.text()).matchAll(/<loc>([^<]+)<\/loc>/g)].map(([, loc]) => loc);
  expect(locations).toEqual([`${site}/`, `${site}/setup/`]);
});

test('the landing page describes Meridian as a macOS app in structured data', async ({ page }) => {
  await page.goto('/');
  const data = JSON.parse((await page.locator('script[type="application/ld+json"]').textContent())!);
  expect(data).toMatchObject({ '@type': 'SoftwareApplication', name: 'Meridian', url: `${site}/`, image: `${site}/og.jpg` });
  expect(data.operatingSystem).toContain('macOS');
});
