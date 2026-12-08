export const downloadRoot = '/download/macos';
export const dmgName = 'Meridian-macOS-universal.dmg';
export const latestKey = 'macos/latest.json';
const noStore = 'private, no-store';
const immutable = 'public, max-age=31536000, immutable';
const tagPattern = /^v\d+\.\d+\.\d+-preview\.[1-9]\d*$/;

type ByteRange = { offset: number; length: number };

type StoredObject = {
  size: number;
  httpEtag: string;
  uploaded: Date;
  writeHttpMetadata(headers: Headers): void;
};

type StoredBody = StoredObject & { body: ReadableStream; text(): Promise<string> };

export type DownloadBucket = {
  get(key: string): Promise<StoredBody | null>;
  get(key: string, options: { onlyIf: Headers; range?: ByteRange }): Promise<StoredObject | StoredBody | null>;
  head(key: string): Promise<StoredObject | null>;
};

export function dmgKey(tag: string) {
  return `macos/${tag}/${dmgName}`;
}

function dmgPath(tag: string) {
  return `${downloadRoot}/${tag}/${dmgName}`;
}

function respond(status: number, headers: HeadersInit, body?: BodyInit | null) {
  const next = new Headers(headers);
  next.set('X-Robots-Tag', 'noindex');
  return new Response(body ?? null, { status, headers: next });
}

function unavailable() {
  return respond(
    503,
    { 'Cache-Control': noStore, 'Content-Type': 'text/html; charset=utf-8', 'Retry-After': '60' },
    `<!doctype html><html lang="en"><meta charset="utf-8"><meta name="robots" content="noindex"><title>Meridian download unavailable</title>
    <h1>Download temporarily unavailable</h1>
    <p>The macOS download could not be reached. Try again in a minute, or <a href="/">return to Meridian</a>.</p></html>`,
  );
}

function notFound() {
  return respond(404, { 'Cache-Control': noStore, 'Content-Type': 'text/plain; charset=utf-8' }, 'Not found');
}

function parseDmgPath(pathname: string) {
  const parts = pathname.slice(downloadRoot.length + 1).split('/');
  return parts.length === 2 && tagPattern.test(parts[0]) && parts[1] === dmgName ? parts[0] : undefined;
}

// The update manifest relayed verbatim for the app's updater: the signature
// inside is what authenticates it, so the worker stays a dumb pipe and any
// future manifest fields flow through without a redeploy.
export async function latestMacosManifest(bucket: DownloadBucket) {
  try {
    const manifest = await bucket.get(latestKey);
    if (manifest) {
      return respond(200, { 'Cache-Control': noStore, 'Content-Type': 'application/json' }, await manifest.text());
    }
    console.warn('Meridian download: no update manifest in R2.');
    return notFound();
  } catch (error) {
    console.warn(`Meridian download: update manifest lookup failed (${error instanceof Error ? error.name : 'unknown error'}).`);
    return unavailable();
  }
}

export async function latestMacosDownload(bucket: DownloadBucket) {
  try {
    const latest = await bucket.get(latestKey);
    const tag = latest ? (JSON.parse(await latest.text()) as { tag?: unknown } | null)?.tag : undefined;
    if (typeof tag === 'string' && tagPattern.test(tag)) {
      return respond(302, { 'Cache-Control': noStore, Location: dmgPath(tag) });
    }
    console.warn('Meridian download: no valid latest macOS pointer in R2.');
  } catch (error) {
    console.warn(`Meridian download: latest pointer lookup failed (${error instanceof Error ? error.name : 'unknown error'}).`);
  }
  return unavailable();
}

function artifactHeaders(object: StoredObject) {
  const headers = new Headers();
  object.writeHttpMetadata(headers);
  headers.set('Accept-Ranges', 'bytes');
  headers.set('Cache-Control', immutable);
  headers.set('Content-Disposition', `attachment; filename="${dmgName}"`);
  headers.set('Content-Type', 'application/x-apple-diskimage');
  headers.set('ETag', object.httpEtag);
  headers.set('Last-Modified', object.uploaded.toUTCString());
  return headers;
}

// A single byte range per RFC 9110. Multiple or malformed ranges are ignored, so the full file is sent.
function byteRange(header: string | null, size: number): ByteRange | 'unsatisfiable' | undefined {
  const match = header?.match(/^bytes=(\d*)-(\d*)$/);
  if (!match || (!match[1] && !match[2])) return undefined;
  const [first, last] = [match[1] ? Number(match[1]) : undefined, match[2] ? Number(match[2]) : undefined];
  if (first === undefined) return last ? { offset: Math.max(size - last!, 0), length: Math.min(last!, size) } : 'unsatisfiable';
  if (last !== undefined && last < first) return undefined;
  if (first >= size) return 'unsatisfiable';
  return { offset: first, length: Math.min(last ?? size - 1, size - 1) - first + 1 };
}

export async function macosArtifactDownload(pathname: string, request: Request, bucket: DownloadBucket) {
  const tag = parseDmgPath(pathname);
  if (!tag) return notFound();
  const key = dmgKey(tag);
  try {
    if (request.method === 'HEAD') {
      const object = await bucket.head(key);
      if (!object) return notFound();
      const headers = artifactHeaders(object);
      headers.set('Content-Length', String(object.size));
      return respond(200, headers);
    }
    let range: ByteRange | undefined;
    if (request.headers.has('Range')) {
      const stored = await bucket.head(key);
      if (!stored) return notFound();
      const requested = byteRange(request.headers.get('Range'), stored.size);
      if (requested === 'unsatisfiable') {
        return respond(416, { 'Cache-Control': noStore, 'Content-Range': `bytes */${stored.size}` });
      }
      range = requested?.offset === 0 && requested.length === stored.size ? undefined : requested;
    }
    const object = await bucket.get(key, range ? { onlyIf: request.headers, range } : { onlyIf: request.headers });
    if (!object) return notFound();
    const headers = artifactHeaders(object);
    if (!('body' in object)) {
      const notModified = request.headers.has('If-None-Match') || request.headers.has('If-Modified-Since');
      return respond(notModified ? 304 : 412, headers);
    }
    if (!range) {
      headers.set('Content-Length', String(object.size));
      return respond(200, headers, object.body);
    }
    headers.set('Content-Length', String(range.length));
    headers.set('Content-Range', `bytes ${range.offset}-${range.offset + range.length - 1}/${object.size}`);
    return respond(206, headers, object.body);
  } catch (error) {
    console.warn(`Meridian download: R2 artifact read failed (${error instanceof Error ? error.name : 'unknown error'}).`);
    return unavailable();
  }
}
