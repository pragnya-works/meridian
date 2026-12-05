const releasesUrl = 'https://github.com/shubho0908/meridian/releases';
const releasesApi = 'https://api.github.com/repos/shubho0908/meridian/releases';
const downloadRoot = '/download/macos';
const dmgName = 'Meridian-macOS-universal.dmg';
const noStore = 'private, no-store';
const assetCacheControl = 'public, max-age=86400, stale-if-error=86400';

type Asset = {
  id: number;
  name: string;
  state: string;
  size: number;
  content_type?: string | null;
};

type Release = {
  id: number;
  draft: boolean;
  published_at: string | null;
  assets: Asset[];
};

type DownloadMethod = 'GET' | 'HEAD';

function assetPath(assetId: number) {
  return `${downloadRoot}/assets/${assetId}/${encodeURIComponent(dmgName)}`;
}

function githubHeaders(token: string, accept: string, authenticate = true) {
  const headers: Record<string, string> = {
    Accept: accept,
    'User-Agent': 'Meridian-Landing-Page',
  };
  if (authenticate) {
    headers.Authorization = `Bearer ${token}`;
    headers['X-GitHub-Api-Version'] = '2022-11-28';
  }
  return headers;
}

function downloadable(asset: Asset) {
  return Number.isSafeInteger(asset.id) && asset.id > 0 && asset.name === dmgName && asset.state === 'uploaded' && asset.size > 0;
}

function unavailable() {
  return new Response(
    `<!doctype html><html lang="en"><meta charset="utf-8"><title>Meridian download unavailable</title>
    <h1>Download temporarily unavailable</h1>
    <p>Try again or <a href="${releasesUrl}">browse GitHub Releases</a>.</p></html>`,
    { status: 503, headers: { 'Cache-Control': noStore, 'Content-Type': 'text/html; charset=utf-8' } },
  );
}

function notFound() {
  return new Response('Not found', {
    status: 404,
    headers: { 'Cache-Control': noStore, 'Content-Type': 'text/plain; charset=utf-8' },
  });
}

async function fetchBinary(fetcher: typeof fetch, input: string, init: RequestInit) {
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 10000);
  try {
    return await fetcher(input, { ...init, signal: controller.signal });
  } finally {
    clearTimeout(timeout);
  }
}

async function latestAsset(token: string, fetcher: typeof fetch) {
  const signal = AbortSignal.timeout(8000);
  let latest: { asset: Asset; id: number; published: number } | undefined;
  for (let page = 1; ; page++) {
    const response = await fetcher(`${releasesApi}?per_page=100&page=${page}`, {
      cache: 'no-store',
      redirect: 'manual',
      signal,
      headers: githubHeaders(token, 'application/vnd.github+json'),
    });
    if (!response.ok) {
      console.warn(`Meridian download: GitHub release lookup returned HTTP ${response.status}.`);
      return undefined;
    }
    const releases: Release[] = await response.json();
    for (const release of releases) {
      const published = release.published_at ? Date.parse(release.published_at) : NaN;
      if (release.draft || !Number.isFinite(published)) continue;
      if (latest && (published < latest.published || (published === latest.published && release.id <= latest.id))) continue;
      const asset = release.assets.find(downloadable);
      if (!asset) continue;
      latest = { asset, id: release.id, published };
    }
    if (response.headers.get('Link')?.includes('rel="next"')) continue;
    return latest?.asset;
  }
}

async function assetMetadata(token: string, assetId: number, fetcher: typeof fetch) {
  const response = await fetcher(`${releasesApi}/assets/${assetId}`, {
    cache: 'no-store',
    redirect: 'manual',
    signal: AbortSignal.timeout(8000),
    headers: githubHeaders(token, 'application/vnd.github+json'),
  });
  if (!response.ok) {
    console.warn(`Meridian download: GitHub asset metadata returned HTTP ${response.status}.`);
    return undefined;
  }
  return await response.json() as Asset;
}

function trustedAssetUrl(url: URL) {
  return url.protocol === 'https:' && (
    url.hostname === 'api.github.com' ||
    url.hostname === 'github.com' ||
    url.hostname === 'githubusercontent.com' ||
    url.hostname.endsWith('.githubusercontent.com')
  );
}

async function assetBinary(token: string, assetId: number, method: DownloadMethod, fetcher: typeof fetch) {
  let url = `${releasesApi}/assets/${assetId}`;
  for (let redirects = 0; redirects < 4; redirects++) {
    const authenticate = new URL(url).hostname === 'api.github.com';
    const response = await fetchBinary(fetcher, url, {
      method,
      cache: 'no-store',
      redirect: 'manual',
      headers: githubHeaders(token, 'application/octet-stream', authenticate),
    });
    if (![301, 302, 303, 307, 308].includes(response.status)) return response;
    const location = response.headers.get('Location');
    await response.body?.cancel();
    if (!location) return undefined;
    const next = new URL(location, url);
    if (!trustedAssetUrl(next)) return undefined;
    url = next.href;
  }
  return undefined;
}

function parseAssetPath(pathname: string) {
  const prefix = `${downloadRoot}/assets/`;
  if (!pathname.startsWith(prefix)) return undefined;
  const parts = pathname.slice(prefix.length).split('/');
  if (parts.length !== 2 || parts[1] !== encodeURIComponent(dmgName) || !/^[1-9]\d*$/.test(parts[0])) return undefined;
  const assetId = Number(parts[0]);
  return Number.isSafeInteger(assetId) ? assetId : undefined;
}

export async function latestMacosDownload(
  token: string | undefined,
  fetcher: typeof fetch = (input, init) => fetch(input, init),
) {
  if (token) {
    try {
      const asset = await latestAsset(token, fetcher);
      if (asset) {
        return new Response(null, {
          status: 302,
          headers: {
            'Cache-Control': noStore,
            'Cache-Tag': 'meridian-download-latest',
            Location: assetPath(asset.id),
          },
        });
      }
    } catch (error) {
      console.warn(`Meridian download: GitHub release lookup failed (${error instanceof Error ? error.name : 'unknown error'}).`);
    }
  }
  return unavailable();
}

export async function macosAssetDownload(
  pathname: string,
  token: string | undefined,
  method: DownloadMethod,
  fetcher: typeof fetch = (input, init) => fetch(input, init),
) {
  const assetId = parseAssetPath(pathname);
  if (!assetId) return notFound();
  if (token) {
    try {
      const metadata = await assetMetadata(token, assetId, fetcher);
      if (metadata && !downloadable(metadata)) return notFound();
      if (metadata) {
        const download = await assetBinary(token, assetId, method, fetcher);
        if (download?.status === 200) {
          const headers = new Headers({
            'Cache-Control': assetCacheControl,
            'Cache-Tag': `meridian-download,meridian-download-asset-${assetId}`,
            'Content-Disposition': `attachment; filename="${dmgName}"`,
            'Content-Type': download.headers.get('Content-Type') ?? metadata.content_type ?? 'application/octet-stream',
          });
          for (const name of ['content-length', 'accept-ranges', 'etag', 'last-modified']) {
            const value = download.headers.get(name);
            if (value) headers.set(name, value);
          }
          return new Response(method === 'HEAD' ? null : download.body, { status: 200, headers });
        }
        console.warn(`Meridian download: GitHub asset download returned HTTP ${download?.status ?? 'no response'}.`);
      }
    } catch (error) {
      console.warn(`Meridian download: GitHub asset download failed (${error instanceof Error ? error.name : 'unknown error'}).`);
    }
  }
  return unavailable();
}
