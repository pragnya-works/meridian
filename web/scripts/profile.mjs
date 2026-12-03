import { chromium } from '@playwright/test';

const url = process.argv[2] ?? 'http://127.0.0.1:4173/';
const browser = await chromium.launch();
const round = (value) => Math.round(value * 100) / 100;
const kib = (bytes) => round(bytes / 1024);

try {
  const coldLoads = [];
  for (let run = 0; run < 5; run += 1) {
    const context = await browser.newContext({
      isMobile: true, hasTouch: true, viewport: { width: 390, height: 844 }, reducedMotion: 'reduce',
    });
    const page = await context.newPage();
    const cdp = await context.newCDPSession(page);
    await cdp.send('Network.enable');
    await cdp.send('Network.setCacheDisabled', { cacheDisabled: true });
    await cdp.send('Network.emulateNetworkConditions', {
      offline: false, latency: 150, downloadThroughput: 1_600_000 / 8, uploadThroughput: 750_000 / 8,
    });
    await cdp.send('Emulation.setCPUThrottlingRate', { rate: 4 });
    await page.addInitScript(() => {
      window.metrics = { lcpMs: 0, cls: 0 };
      new PerformanceObserver((list) => {
        for (const entry of list.getEntries()) window.metrics.lcpMs = entry.startTime;
      }).observe({ type: 'largest-contentful-paint', buffered: true });
      new PerformanceObserver((list) => {
        for (const entry of list.getEntries()) if (!entry.hadRecentInput) window.metrics.cls += entry.value;
      }).observe({ type: 'layout-shift', buffered: true });
    });
    await page.goto(url);
    await page.evaluate(() => document.fonts.ready);
    await page.waitForFunction(() => window.metrics.lcpMs > 0);
    const metrics = await page.evaluate(() => {
      const entries = performance.getEntriesByType('resource');
      const navigation = performance.getEntriesByType('navigation')[0];
      return {
        ...window.metrics,
        fcpMs: performance.getEntriesByName('first-contentful-paint')[0]?.startTime,
        bytes: [navigation, ...entries].reduce((bytes, entry) => bytes + entry.transferSize, 0),
        requests: entries.filter((entry) => entry.transferSize > 0).length + 1,
      };
    });
    coldLoads.push({
      lcpMs: metrics.lcpMs, fcpMs: metrics.fcpMs, cls: round(metrics.cls),
      transferKiB: kib(metrics.bytes), requests: metrics.requests,
    });
    await context.close();
  }
  console.log('Cold loads, 4× CPU slowdown, 1.6 Mbps down, 150 ms latency:');
  console.table(coldLoads);

  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, reducedMotion: 'reduce' });
  const cdp = await page.context().newCDPSession(page);
  await page.goto(url);
  await page.getByRole('button', { name: 'Git', exact: true }).click();
  await page.getByRole('button', { name: 'Give a thread its own checkout' }).waitFor();
  const snapshot = async () => {
    await cdp.send('HeapProfiler.collectGarbage');
    const { usedSize } = await cdp.send('Runtime.getHeapUsage');
    const { nodes, jsEventListeners } = await cdp.send('Memory.getDOMCounters');
    return { heapKiB: kib(usedSize), nodes, jsEventListeners };
  };
  const count = 120;
  const cycle = () => page.evaluate(async (count) => {
    const filters = [...document.querySelectorAll('#features button[aria-pressed]')];
    const faq = document.querySelector('#faq button[aria-expanded]');
    for (let index = 0; index < count; index += 1) {
      const filter = filters[index % filters.length];
      filter.click();
      faq.click();
      await new Promise((resolve) => requestAnimationFrame(resolve));
      if (filter.getAttribute('aria-pressed') !== 'true' || faq.getAttribute('aria-expanded') !== String(index % 2 === 0)) {
        throw new Error(`Interaction ${index + 1} did not update both controls`);
      }
    }
  }, count);
  // Warm React and the browser's JS engine before comparing equal workloads.
  for (let warmup = 0; warmup < 4; warmup += 1) await cycle();
  const snapshots = [await snapshot()];
  for (let pass = 0; pass < 4; pass += 1) {
    await cycle();
    snapshots.push(await snapshot());
  }
  console.log(`Post-GC memory after each batch of ${count} filter changes and ${count} FAQ toggles:`);
  console.table(snapshots);
} finally {
  await browser.close();
}
