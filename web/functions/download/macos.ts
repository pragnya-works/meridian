const releasesUrl = 'https://github.com/shubho0908/meridian/releases';
const releasesApi = 'https://api.github.com/repos/shubho0908/meridian/releases';
const dmgName = 'Meridian-macOS-universal.dmg';
const cacheControl = 'private, no-store';

type Release = {
  id: number;
  tag_name: string;
  draft: boolean;
  published_at: string | null;
  assets: { name: string; state: string; size: number }[];
};

export function onRequestGet({ env }: { env: { MERIDIAN_DOWNLOAD_TOKEN?: string } }) {
  return macosDownload(env.MERIDIAN_DOWNLOAD_TOKEN);
}

export async function macosDownload(
  token: string | undefined,
  fetchReleases: typeof fetch = (input, init) => fetch(input, init),
) {
  if (token) {
    try {
      const signal = AbortSignal.timeout(8000);
      let latest: { tag: string; id: number; published: number } | undefined;
      for (let page = 1; ; page++) {
        const response = await fetchReleases(`${releasesApi}?per_page=100&page=${page}`, {
          cache: 'no-store',
          redirect: 'manual',
          signal,
          headers: {
            Accept: 'application/vnd.github+json',
            Authorization: `Bearer ${token}`,
            'User-Agent': 'Meridian-Landing-Page',
            'X-GitHub-Api-Version': '2022-11-28',
          },
        });
        if (!response.ok) {
          console.warn(`Meridian download: GitHub release lookup returned HTTP ${response.status}.`);
          break;
        }
        const releases: Release[] = await response.json();
        for (const release of releases) {
          const published = release.published_at ? Date.parse(release.published_at) : NaN;
          if (release.draft || !Number.isFinite(published)) continue;
          if (latest && (published < latest.published || (published === latest.published && release.id <= latest.id))) continue;
          if (!release.assets.some(({ name, state, size }) => name === dmgName && state === 'uploaded' && size > 0)) continue;
          latest = { tag: release.tag_name, id: release.id, published };
        }
        if (response.headers.get('Link')?.includes('rel="next"')) continue;
        if (latest) {
          return new Response(null, {
            status: 302,
            headers: {
              'Cache-Control': cacheControl,
              Location: `${releasesUrl}/download/${encodeURIComponent(latest.tag)}/${dmgName}`,
            },
          });
        }
        break;
      }
    } catch (error) {
      console.warn(`Meridian download: GitHub release lookup failed (${error instanceof Error ? error.name : 'unknown error'}).`);
    }
  }

  return new Response(
    `<!doctype html><html lang="en"><meta charset="utf-8"><title>Meridian download unavailable</title>
    <h1>Download temporarily unavailable</h1>
    <p>Try again or <a href="${releasesUrl}">browse GitHub Releases</a>.</p></html>`,
    { status: 503, headers: { 'Cache-Control': cacheControl, 'Content-Type': 'text/html; charset=utf-8' } },
  );
}
