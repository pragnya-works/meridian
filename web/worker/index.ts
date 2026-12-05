import { downloadRoot, latestMacosDownload, macosArtifactDownload, type DownloadBucket } from './macos-download';

type Env = {
  ASSETS: { fetch(request: Request): Promise<Response> };
  DOWNLOADS: DownloadBucket;
};

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const pathname = new URL(request.url).pathname;
    if (pathname !== downloadRoot && !pathname.startsWith(`${downloadRoot}/`)) return env.ASSETS.fetch(request);
    if (request.method !== 'GET' && request.method !== 'HEAD') {
      return new Response(null, { status: 405, headers: { Allow: 'GET, HEAD', 'Cache-Control': 'private, no-store' } });
    }
    if (pathname === downloadRoot) return latestMacosDownload(env.DOWNLOADS);
    return macosArtifactDownload(pathname, request, env.DOWNLOADS);
  },
};
