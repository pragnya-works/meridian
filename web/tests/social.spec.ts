import { expect, test } from '@playwright/test';

const site = 'https://getmeridian-app.com';
const repo = 'https://github.com/pragnya-works/meridian';

/** Width and height from a baseline or progressive JPEG's start-of-frame marker. */
function jpegSize(bytes: Buffer) {
  for (let at = 2; at + 9 < bytes.length; at += 2 + bytes.readUInt16BE(at + 2)) {
    const marker = bytes[at + 1];
    if (marker === 0xc0 || marker === 0xc2) return { width: bytes.readUInt16BE(at + 7), height: bytes.readUInt16BE(at + 5) };
  }
  throw new Error('No JPEG frame header');
}

const pngSize = (bytes: Buffer) => ({ width: bytes.readUInt32BE(16), height: bytes.readUInt32BE(20) });

test('the published JPEG retains the Dawn background on both sides of the workspace', async ({ page }) => {
  await page.goto('/og.jpg');
  const edges = await page.evaluate(async () => {
    const image = document.images[0];
    await image.decode();
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 1;
    const context = canvas.getContext('2d')!;
    return [0.04, 0.96].map((x) => {
      context.drawImage(image, x * image.naturalWidth, image.naturalHeight * 0.75, 32, 32, 0, 0, 1, 1);
      const [red, green, blue] = context.getImageData(0, 0, 1, 1).data;
      return blue - Math.max(red, green);
    });
  });
  for (const blueContrast of edges) expect(blueContrast).toBeGreaterThan(60);
});

for (const path of ['/', '/setup/', '/changelog/']) {
  test(`${path} shares a large card with the social image`, async ({ page, request }) => {
    await page.goto(path);
    const meta = (key: string) => page.locator(`meta[property="${key}"], meta[name="${key}"]`).getAttribute('content');

    expect(await page.locator('link[rel="canonical"]').getAttribute('href')).toBe(`${site}${path}`);
    expect(await meta('og:url')).toBe(`${site}${path}`);
    expect(await meta('robots')).toBe('index, follow, max-image-preview:large, max-snippet:-1');
    expect(await page.locator('link[rel="describedby"]').getAttribute('href')).toBe(`${site}/llms.txt`);
    const description = await meta('description');
    expect(description!.length).toBeGreaterThanOrEqual(140);
    expect(description!.length).toBeLessThanOrEqual(160);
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

test('crawlers find every public page in the sitemap', async ({ request }) => {
  const robots = await request.get('/robots.txt');
  expect(robots.headers()['content-type']).toContain('text/plain');
  expect(await robots.text()).toContain(`Sitemap: ${site}/sitemap.xml`);

  const sitemap = await request.get('/sitemap.xml');
  expect(sitemap.headers()['content-type']).toContain('xml');
  const xml = await sitemap.text();
  const locations = [...xml.matchAll(/<loc>([^<]+)<\/loc>/g)].map(([, loc]) => loc);
  expect(locations).toEqual([`${site}/`, `${site}/setup/`, `${site}/changelog/`]);
  const blocks = [...xml.matchAll(/<url>([\s\S]*?)<\/url>/g)].map((match) => match[1]);
  expect(blocks).toHaveLength(3);
  for (const block of blocks) expect(block).toMatch(/<lastmod>\d{4}-\d{2}-\d{2}<\/lastmod>/);
});

test('llms.txt names the site and every public page', async ({ request }) => {
  const response = await request.get('/llms.txt');
  expect(response.ok()).toBe(true);
  expect(response.headers()['content-type']).toContain('text/plain');
  const text = await response.text();
  expect(text.startsWith('# Meridian\n')).toBe(true);
  expect(text).toContain(`${site}/`);
  expect(text).toContain(`${site}/setup/`);
  expect(text).toContain(`${site}/changelog/`);
  expect(text).toContain('Local-first doesn\'t mean offline.');
  expect(text).toContain(`open source under the MIT license. The source is at ${repo}, and issues go to ${repo}/issues.`);
});

test('an unknown path is a 404 and stays out of the sitemap', async ({ request }) => {
  const response = await request.get('/no-such-page', { maxRedirects: 0 });
  expect(response.status()).toBe(404);
  const html = await response.text();
  expect(html).toContain('Page not found');
  expect(html).toContain('noindex');
  expect(await (await request.get('/sitemap.xml')).text()).not.toContain('no-such-page');
});

test('the setup guide has one slash form', async ({ request }) => {
  const response = await request.get('/setup', { maxRedirects: 0 });
  expect([301, 307, 308]).toContain(response.status());
  expect(response.headers().location ?? '').toMatch(/\/setup\/$/);
});

test('the landing page describes Meridian as a macOS app in structured data', async ({ page, request }) => {
  const html = await (await request.get('/')).text();
  await page.goto('/');
  const data = JSON.parse((await page.locator('#site-jsonld').textContent())!);
  const nodes = data['@graph'] as { '@type': string; [key: string]: unknown }[];
  const app = nodes.find((item) => item['@type'] === 'SoftwareApplication');
  expect(app).toMatchObject({
    name: 'Meridian',
    url: `${site}/`,
    image: `${site}/og.jpg`,
    applicationCategory: 'DeveloperApplication',
    isAccessibleForFree: true,
    license: `${repo}/blob/main/LICENSE`,
    sameAs: [repo],
    offers: { '@type': 'Offer', price: 0, priceCurrency: 'USD' },
  });
  expect(String(app?.operatingSystem)).toContain('macOS');
  expect(nodes.find((item) => item['@type'] === 'SoftwareSourceCode')).toEqual({
    '@type': 'SoftwareSourceCode',
    '@id': `${site}/#source`,
    name: 'Meridian',
    url: repo,
    codeRepository: repo,
    programmingLanguage: 'Rust',
    license: `${repo}/blob/main/LICENSE`,
    targetProduct: { '@id': `${site}/#app` },
  });
  expect(JSON.stringify(data)).not.toContain('aggregateRating');
  const documentText = (source: string) => source.replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, '').replaceAll('&#x27;', "'").replaceAll('&#39;', "'");
  const serverText = documentText(html);
  const features = app!.featureList as string[];
  expect(features.length).toBeGreaterThan(0);
  for (const feature of features) expect(serverText).toContain(feature);
  expect(documentText(await page.content())).toContain('Use your own model endpoint');
  const questions = nodes.find((item) => item['@type'] === 'FAQPage')!.mainEntity as { name: string; acceptedAnswer: { text: string } }[];
  expect(questions.length).toBeGreaterThan(0);
  for (const question of questions) {
    expect(serverText).toContain(question.name);
    expect(serverText).toContain(question.acceptedAnswer.text);
    await expect(page.getByRole('button', { name: question.name })).toBeVisible();
  }
});

test('the setup guide keeps its own structured data', async ({ page }) => {
  await page.goto('/setup/');
  const data = JSON.parse((await page.locator('#site-jsonld').textContent())!);
  const types = (data['@graph'] as { '@type': string }[]).map((item) => item['@type']);
  expect(types).toContain('SoftwareApplication');
  expect(types).toContain('WebPage');
  expect(types).not.toContain('FAQPage');
  expect(JSON.stringify(data)).not.toContain('aggregateRating');
});
