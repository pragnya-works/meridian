import { expect, test, type Locator } from '@playwright/test';

test('the download artwork fades in from the copy seam', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/');
  const card = page.locator('.download-card');
  const art = page.locator('.download-art');
  await card.scrollIntoViewIfNeeded();
  const cardBox = await card.boundingBox();
  const artBox = await art.boundingBox();
  if (!cardBox || !artBox) throw new Error('The download card is not rendered');

  const initialFrame = await art.evaluate((element) => {
    const canvas = element as HTMLCanvasElement;
    const context = canvas.getContext('2d');
    if (!context) return 0;
    const pixels = context.getImageData(250, 150, 100, 100).data;
    let sum = 0;
    for (let index = 0; index < pixels.length; index += 1) sum = (sum + pixels[index] * (index + 1)) % 1000000007;
    return sum;
  });
  await page.waitForFunction((initial) => {
    const canvas = document.querySelector<HTMLCanvasElement>('.download-art');
    const context = canvas?.getContext('2d');
    if (!context) return false;
    const pixels = context.getImageData(250, 150, 100, 100).data;
    let sum = 0;
    for (let index = 0; index < pixels.length; index += 1) sum = (sum + pixels[index] * (index + 1)) % 1000000007;
    return sum !== initial;
  }, initialFrame);

  await page.mouse.move(artBox.x + 24, artBox.y + artBox.height / 2);
  await page.waitForFunction(() => {
    const canvas = document.querySelector<HTMLCanvasElement>('.download-art');
    const context = canvas?.getContext('2d');
    if (!canvas || !context) return false;
    const rect = canvas.getBoundingClientRect();
    const scale = canvas.width / rect.width;
    const pixels = context.getImageData(0, Math.round(110 * scale), Math.round(80 * scale), Math.round(180 * scale)).data;
    for (let index = 3; index < pixels.length; index += 4) {
      if (pixels[index] > 0) return true;
    }
    return false;
  });

  const screenshot = await card.screenshot();
  const metrics = await page.evaluate(async ({ image, cardWidth, cardHeight, artX, artCenterY }) => {
    const binary = atob(image);
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
    const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/png' }));
    const canvas = document.createElement('canvas');
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    const context = canvas.getContext('2d', { willReadFrequently: true });
    if (!context) throw new Error('Could not decode the download card screenshot');
    context.drawImage(bitmap, 0, 0);
    const pixels = context.getImageData(0, 0, canvas.width, canvas.height).data;
    const scaleX = bitmap.width / cardWidth;
    const scaleY = bitmap.height / cardHeight;
    const seamX = Math.round(artX * scaleX);
    const centerY = Math.round(artCenterY * scaleY);
    const rowInset = Math.round(80 * scaleY);
    const y0 = Math.max(0, centerY - rowInset);
    const y1 = Math.min(bitmap.height - 1, centerY + rowInset);
    const scan = (from: number, to: number) => {
      const x0 = Math.max(0, seamX + Math.round(from * scaleX));
      const x1 = Math.min(bitmap.width - 2, seamX + Math.round(to * scaleX));
      let total = 0;
      let count = 0;
      let maximum = 0;
      for (let y = y0; y <= y1; y += 1) {
        for (let x = x0; x <= x1; x += 1) {
          const left = (y * bitmap.width + x) * 4;
          const right = left + 4;
          const difference = Math.abs(pixels[left] - pixels[right])
            + Math.abs(pixels[left + 1] - pixels[right + 1])
            + Math.abs(pixels[left + 2] - pixels[right + 2]);
          total += difference;
          maximum = Math.max(maximum, difference);
          count += 1;
        }
      }
      return { mean: total / count, maximum };
    };
    return {
      copy: scan(-36, -1),
      seam: scan(0, 7),
      edge: scan(0, 23),
      middle: scan(24, 47),
      full: scan(72, 95),
    };
  }, {
    image: screenshot.toString('base64'),
    cardWidth: cardBox.width,
    cardHeight: cardBox.height,
    artX: artBox.x - cardBox.x,
    artCenterY: artBox.y + artBox.height / 2 - cardBox.y,
  });

  expect(metrics.seam.maximum).toBeLessThan(32);
  expect(metrics.edge.mean).toBeLessThan(metrics.copy.mean + 3);
  expect(metrics.middle.mean).toBeGreaterThan(metrics.edge.mean * 1.5);
  expect(metrics.full.mean).toBeGreaterThan(metrics.edge.mean * 1.5);
  expect(metrics.full.mean).toBeGreaterThan(metrics.copy.mean + 3);
});

async function seamMarkPose(art: Locator) {
  return art.evaluate((element) => {
    const canvas = element as HTMLCanvasElement;
    const context = canvas.getContext('2d');
    if (!context) throw new Error('The download artwork has no 2D context');
    const scale = canvas.width / canvas.getBoundingClientRect().width;
    const { width, height } = canvas;
    const pixels = context.getImageData(0, 0, width, height).data;
    const band = (from: number, to: number) => {
      let top = Infinity;
      let red = 0;
      let blue = 0;
      let count = 0;
      for (let y = 0; y < height; y += 1) {
        for (let x = Math.round(width / 2 + from * scale); x <= Math.round(width / 2 + to * scale); x += 1) {
          const index = (y * width + x) * 4;
          if (pixels[index + 3] < 220) continue;
          top = Math.min(top, y / scale);
          red += pixels[index];
          blue += pixels[index + 2];
          count += 1;
        }
      }
      return { top, tint: count ? (blue - red) / count : 0 };
    };
    const box = Math.min((width / scale) * 0.82, (height / scale) * 0.8);
    return { left: band(-40, -10), right: band(10, 40), rise: box * 0.099, state: canvas.dataset.state };
  });
}

test('the download artwork splits into the Seam mark when it comes into view', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/');
  const art = page.locator('.download-art');
  const closed = await seamMarkPose(art);
  expect(closed.state).toBeUndefined();
  expect(Math.abs(closed.right.top - closed.left.top)).toBeLessThan(closed.rise * 0.25);

  await art.scrollIntoViewIfNeeded();
  await expect(art).toHaveAttribute('data-state', 'settled', { timeout: 5000 });
  const settled = await seamMarkPose(art);
  expect(settled.left.top - settled.right.top).toBeGreaterThan(settled.rise * 0.7);
  expect(settled.left.top - settled.right.top).toBeLessThan(settled.rise * 1.3);
  expect(settled.right.tint).toBeGreaterThan(40);
  expect(Math.abs(settled.left.tint)).toBeLessThan(24);
});

test('with motion off the download artwork shows the settled Seam mark', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/');
  const art = page.locator('.download-art');
  await art.scrollIntoViewIfNeeded();
  await expect(art).toHaveAttribute('data-state', 'settled');
  const pose = await seamMarkPose(art);
  expect(pose.left.top - pose.right.top).toBeGreaterThan(pose.rise * 0.7);
});
