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
  });
}
