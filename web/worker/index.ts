import { macosDownload } from './macos-download';

type Env = {
  ASSETS: { fetch(request: Request): Promise<Response> };
  MERIDIAN_DOWNLOAD_TOKEN?: string;
};

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    if (new URL(request.url).pathname !== '/download/macos') return env.ASSETS.fetch(request);
    if (request.method !== 'GET') return new Response(null, { status: 405, headers: { Allow: 'GET' } });
    return macosDownload(env.MERIDIAN_DOWNLOAD_TOKEN);
  },
};
