import type { Locator } from '@playwright/test';

export async function unexpectedTextFonts(scope: Locator) {
  return scope.evaluate((root) => {
    const text = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    const unexpected = new Set<string>();
    for (let node = text.nextNode(); node; node = text.nextNode()) {
      const parent = node.parentElement;
      const content = node.textContent?.trim();
      if (!content || !parent?.getClientRects().length) continue;
      const family = getComputedStyle(parent).fontFamily.split(',')[0].replace(/["']/g, '').trim();
      if (!['Geist', 'Geist Mono', 'Newsreader'].includes(family)) unexpected.add(`${family}: ${content.slice(0, 40)}`);
    }
    return [...unexpected];
  });
}
