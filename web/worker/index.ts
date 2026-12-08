import { handleChangelogApi, syncChangelogSnapshot, type ChangelogEnv } from './changelog-api';
import { downloadRoot, latestMacosDownload, latestMacosManifest, macosArtifactDownload, type DownloadBucket } from './macos-download';

type Env = ChangelogEnv & {
  ASSETS: { fetch(request: Request): Promise<Response> };
  DOWNLOADS: DownloadBucket;
};

function forDownload(response: Response) {
  const headers = new Headers(response.headers);
  headers.set('X-Content-Type-Options', 'nosniff');
  headers.set('Referrer-Policy', 'strict-origin-when-cross-origin');
  headers.set('X-Robots-Tag', 'noindex');
  return new Response(response.body, { status: response.status, statusText: response.statusText, headers });
}

export default {
  async fetch(request: Request, env: Env, ctx: { waitUntil(promise: Promise<unknown>): void }): Promise<Response> {
    const pathname = new URL(request.url).pathname;
    if (pathname === '/api/changelog' || pathname.startsWith('/api/changelog/')) return handleChangelogApi(request, env, ctx);
    if (pathname !== downloadRoot && !pathname.startsWith(`${downloadRoot}/`)) return env.ASSETS.fetch(request);
    if (request.method !== 'GET' && request.method !== 'HEAD') {
      return forDownload(new Response(null, { status: 405, headers: { Allow: 'GET, HEAD', 'Cache-Control': 'private, no-store' } }));
    }
    if (pathname === downloadRoot) return forDownload(await latestMacosDownload(env.DOWNLOADS));
    if (pathname === `${downloadRoot}/latest.json`) return forDownload(await latestMacosManifest(env.DOWNLOADS));
    return forDownload(await macosArtifactDownload(pathname, request, env.DOWNLOADS));
  },

  async scheduled(_event: unknown, env: Env): Promise<void> {
    try {
      await syncChangelogSnapshot(env);
    } catch (error) {
      console.warn(`Meridian changelog: scheduled sync failed (${error instanceof Error ? error.name : 'unknown error'}).`);
    }
  },
};
