import { downloadRoot, latestMacosDownload, macosArtifactDownload, type DownloadBucket } from './macos-download';

type Env = {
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
  async fetch(request: Request, env: Env): Promise<Response> {
    const pathname = new URL(request.url).pathname;
    if (pathname !== downloadRoot && !pathname.startsWith(`${downloadRoot}/`)) return env.ASSETS.fetch(request);
    if (request.method !== 'GET' && request.method !== 'HEAD') {
      return forDownload(new Response(null, { status: 405, headers: { Allow: 'GET, HEAD', 'Cache-Control': 'private, no-store' } }));
    }
    if (pathname === downloadRoot) return forDownload(await latestMacosDownload(env.DOWNLOADS));
    return forDownload(await macosArtifactDownload(pathname, request, env.DOWNLOADS));
  },
};
