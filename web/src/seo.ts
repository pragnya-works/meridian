import { faq } from './faq.ts';
import { changelogUrl, macosDownload, setupGuideUrl, sourceIssues, sourceLicense, sourceRepo } from './links.ts';

export const siteOrigin = 'https://getmeridian-app.com';

const ogImage = `${siteOrigin}/og.jpg`;
const cardAlt = 'Meridian, one place for your coding agents. Four agent threads appear beside a code diff fixing webhook retries, with 42 tests passing.';

export const indexRobots = 'index, follow, max-image-preview:large, max-snippet:-1';

const setupDescription = 'Install the Meridian preview for macOS 13 or later, on Apple Silicon or Intel. Connect a coding agent, or point OpenCode at your own model endpoint.';
const changelogDescription = "Follow Meridian's public changelog and roadmap, with shipped features, active work, and planned capabilities synced from the team's Linear project.";

export const pages = {
  landing: {
    path: '/',
    title: 'Meridian | A local workspace for coding agents on macOS',
    description: 'Meridian is a local-first workspace for coding agents. Run Codex, Claude Code, OpenCode, and more in persistent threads on the machine that holds your code.',
    social: 'Run coding agents side by side and pick up threads later. macOS preview for Apple Silicon and Intel.',
    updated: '2026-12-11',
  },
  setup: {
    path: setupGuideUrl,
    title: 'Install the Meridian preview on macOS',
    description: setupDescription,
    social: setupDescription,
    updated: '2026-12-11',
  },
  changelog: {
    path: changelogUrl,
    title: 'Meridian changelog and roadmap',
    description: changelogDescription,
    social: changelogDescription,
    updated: '2026-12-11',
  },
} as const;

export type PublicPage = keyof typeof pages;

const featureList = [
  'Follow a run as it happens',
  'Answer when the agent asks',
  'Give a thread its own checkout',
  'Approve commands before they run',
  'Use Meridian from an MCP client',
  'Queue the next message',
  'Review changes after a turn',
  'Choose how much a thread can do',
  "Track the agent's plan",
  'Use your own model endpoint',
];

export function structuredData(page: PublicPage) {
  const meta = pages[page];
  const url = siteOrigin + meta.path;
  const graph: Record<string, unknown>[] = [
    {
      '@type': 'WebSite',
      '@id': `${siteOrigin}/#website`,
      name: 'Meridian',
      url: `${siteOrigin}/`,
      description: pages.landing.description,
      inLanguage: 'en',
    },
    {
      '@type': 'WebPage',
      '@id': `${url}#webpage`,
      url,
      name: meta.title,
      description: meta.description,
      isPartOf: { '@id': `${siteOrigin}/#website` },
      about: { '@id': `${siteOrigin}/#app` },
      inLanguage: 'en',
      primaryImageOfPage: { '@type': 'ImageObject', url: ogImage },
    },
    {
      '@type': 'SoftwareApplication',
      '@id': `${siteOrigin}/#app`,
      name: 'Meridian',
      url: `${siteOrigin}/`,
      image: ogImage,
      description: pages.landing.description,
      applicationCategory: 'DeveloperApplication',
      operatingSystem: 'macOS 13 or later',
      downloadUrl: `${siteOrigin}${macosDownload}`,
      installUrl: `${siteOrigin}${setupGuideUrl}`,
      isAccessibleForFree: true,
      featureList,
      license: sourceLicense,
      sameAs: [sourceRepo],
      offers: {
        '@type': 'Offer',
        price: 0,
        priceCurrency: 'USD',
        url: `${siteOrigin}${macosDownload}`,
      },
    },
    {
      '@type': 'SoftwareSourceCode',
      '@id': `${siteOrigin}/#source`,
      name: 'Meridian',
      url: sourceRepo,
      codeRepository: sourceRepo,
      programmingLanguage: 'Rust',
      license: sourceLicense,
      targetProduct: { '@id': `${siteOrigin}/#app` },
    },
  ];
  if (page === 'landing') {
    graph.push({
      '@type': 'FAQPage',
      '@id': `${siteOrigin}/#faq`,
      mainEntity: faq.map((item) => ({
        '@type': 'Question',
        name: item.title,
        acceptedAnswer: { '@type': 'Answer', text: item.answer },
      })),
    });
  }
  return { '@context': 'https://schema.org', '@graph': graph };
}

export function jsonLdText(page: PublicPage) {
  return JSON.stringify(structuredData(page)).replaceAll('<', '\\u003c');
}

function esc(value: string) {
  return value.replaceAll('&', '&amp;').replaceAll('"', '&quot;').replaceAll('<', '&lt;');
}

export function headMarkup(page: PublicPage | 'missing') {
  if (page === 'missing') {
    return [
      '<meta name="robots" content="noindex">',
      '<title>Page not found</title>',
    ].join('\n  ');
  }
  const meta = pages[page];
  const url = siteOrigin + meta.path;
  return [
    `<meta name="description" content="${esc(meta.description)}">`,
    `<meta name="robots" content="${indexRobots}">`,
    `<link rel="canonical" href="${url}">`,
    `<link rel="describedby" href="${siteOrigin}/llms.txt">`,
    '<meta property="og:site_name" content="Meridian">',
    '<meta property="og:locale" content="en_US">',
    '<meta property="og:type" content="website">',
    `<meta property="og:url" content="${url}">`,
    `<meta property="og:title" content="${esc(meta.title)}">`,
    `<meta property="og:description" content="${esc(meta.social)}">`,
    `<meta property="og:image" content="${ogImage}">`,
    '<meta property="og:image:type" content="image/jpeg">',
    '<meta property="og:image:width" content="2400">',
    '<meta property="og:image:height" content="1260">',
    `<meta property="og:image:alt" content="${esc(cardAlt)}">`,
    '<meta name="twitter:card" content="summary_large_image">',
    `<meta name="twitter:title" content="${esc(meta.title)}">`,
    `<meta name="twitter:description" content="${esc(meta.social)}">`,
    `<meta name="twitter:image" content="${ogImage}">`,
    `<meta name="twitter:image:alt" content="${esc(cardAlt)}">`,
    `<title>${esc(meta.title)}</title>`,
    `<script type="application/ld+json" id="site-jsonld">${jsonLdText(page)}</script>`,
  ].join('\n  ');
}

function sitemapXml() {
  const urls = Object.values(pages).map((page) => `  <url><loc>${siteOrigin}${page.path}</loc><lastmod>${page.updated}</lastmod></url>`).join('\n');
  return `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${urls}\n</urlset>\n`;
}

function robotsTxt() {
  return `User-agent: *\nAllow: /\n\nSitemap: ${siteOrigin}/sitemap.xml\n`;
}

function llmsTxt() {
  const home = `${siteOrigin}/`;
  const setup = `${siteOrigin}${setupGuideUrl}`;
  return `# Meridian

> ${pages.landing.description}

Base URL: ${siteOrigin}/

The macOS preview runs on Apple Silicon and Intel Macs with macOS 13 or later. Preview builds aren't notarized by Apple. The DMG contains the desktop app and an embedded server. Rust is required only if you build from source.

- The runtime keeps thread history and queued messages in SQLite on the workspace machine.
- Local-first doesn't mean offline. Agents and configured model endpoints can still use the network and receive workspace content.
- Meridian connects to Codex directly and to the other presets over ACP. Claude Code uses the Claude Agent ACP bridge.
- A custom model needs OpenCode 2.x on the machine running Meridian. The endpoint must support streaming and tool calls over OpenAI Chat Completions or Anthropic Messages.
- meridian serve listens on 127.0.0.1:7373 by default. meridian mcp serves stdio clients, also while the app is open. Their threads ask for approval unless --max-access allows more.
- Meridian is open source under the MIT license. The source is at ${sourceRepo}, and issues go to ${sourceIssues}.

## Pages

- [Home](${home}): Product, agent presets, and the macOS download
- [Setup guide](${setup}): ${pages.setup.description}
- [Changelog](${siteOrigin}${changelogUrl}): ${pages.changelog.description}
`;
}

export function crawlAsset(pathname: string | undefined) {
  if (pathname === '/sitemap.xml') return { name: 'sitemap.xml', type: 'application/xml; charset=utf-8', body: sitemapXml() };
  if (pathname === '/robots.txt') return { name: 'robots.txt', type: 'text/plain; charset=utf-8', body: robotsTxt() };
  if (pathname === '/llms.txt') return { name: 'llms.txt', type: 'text/plain; charset=utf-8', body: llmsTxt() };
}
