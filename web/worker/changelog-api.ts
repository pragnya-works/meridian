import {
  changelogLanes,
  changelogPriorities,
  type ChangelogItem,
  type ChangelogResponse,
  type CreateChangelogItemInput,
  type UpdateChangelogItemInput,
} from '../src/changelog-contract';
import {
  createChangelogItem,
  LinearServiceError,
  readChangelog,
  updateChangelogItem,
  type LinearChangelogEnv,
} from './linear-changelog';

type ChangelogSnapshotBucket = {
  get(key: string): Promise<{ text(): Promise<string> } | null>;
  put(key: string, value: string, options?: { httpMetadata?: { contentType?: string } }): Promise<unknown>;
};

export type ChangelogEnv = LinearChangelogEnv & {
  CHANGELOG_ADMIN_TOKEN?: string;
  CHANGELOG_CACHE_SECONDS?: string;
  CHANGELOG_SNAPSHOT_KEY?: string;
  DOWNLOADS?: ChangelogSnapshotBucket;
};

type WorkerContext = {
  waitUntil(promise: Promise<unknown>): void;
};

const apiPath = '/api/changelog';
const encoder = new TextEncoder();

function json(value: unknown, init: ResponseInit = {}) {
  const headers = new Headers(init.headers);
  headers.set('Content-Type', 'application/json; charset=utf-8');
  headers.set('X-Content-Type-Options', 'nosniff');
  headers.set('Referrer-Policy', 'strict-origin-when-cross-origin');
  if (!headers.has('Cache-Control')) headers.set('Cache-Control', 'private, no-store');
  return new Response(JSON.stringify(value), { ...init, headers });
}

function apiError(status: number, code: string, message: string) {
  return json({ error: { code, message } }, { status });
}

let cacheGeneration = 0;

function cacheKey(request: Request, generation = cacheGeneration) {
  const url = new URL(request.url);
  url.pathname = apiPath;
  url.search = `v=${generation}`;
  url.hash = '';
  return new Request(url, { method: 'GET' });
}

function cacheSeconds(env: ChangelogEnv) {
  const parsed = Number.parseInt(env.CHANGELOG_CACHE_SECONDS ?? '20', 10);
  return Number.isFinite(parsed) && parsed >= 0 ? Math.min(parsed, 60) : 20;
}

function edgeCache() {
  return typeof caches === 'undefined' ? undefined : (caches as CacheStorage & { default: Cache }).default;
}

async function clearCachedChangelog(request: Request) {
  const previousGeneration = cacheGeneration;
  cacheGeneration += 1;
  try {
    await edgeCache()?.delete(cacheKey(request, previousGeneration));
  } catch {
  }
}

class SnapshotStoreError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'SnapshotStoreError';
  }
}

function serviceError(error: unknown) {
  if (error instanceof SnapshotStoreError) {
    return apiError(502, 'snapshot_store_unavailable', 'The public changelog snapshot could not be stored.');
  }
  if (error instanceof LinearServiceError && error.kind === 'not_configured') {
    return apiError(503, 'linear_not_configured', 'Linear sync is not configured.');
  }
  return apiError(502, 'linear_unavailable', 'Linear is unavailable. Try again in a moment.');
}

function validSnapshotItem(value: unknown): value is ChangelogItem {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
  const item = value as Partial<ChangelogItem>;
  return typeof item.id === 'string'
    && typeof item.identifier === 'string'
    && typeof item.title === 'string'
    && changelogLanes.some((laneName) => laneName === item.lane)
    && typeof item.stateName === 'string'
    && changelogPriorities.some((priorityName) => priorityName === item.priority)
    && (typeof item.phase === 'string' || item.phase === null)
    && typeof item.createdAt === 'string'
    && typeof item.updatedAt === 'string'
    && (typeof item.shippedAt === 'string' || item.shippedAt === null);
}

function snapshotPayload(value: unknown): ChangelogResponse | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  const candidate = value as Partial<ChangelogResponse>;
  if (!Array.isArray(candidate.items) || candidate.items.length > 1000 || typeof candidate.generatedAt !== 'string') return undefined;
  if (!candidate.items.every(validSnapshotItem)) return undefined;
  return { items: candidate.items, generatedAt: candidate.generatedAt };
}

function snapshotKey(env: ChangelogEnv) {
  return env.CHANGELOG_SNAPSHOT_KEY || 'changelog/public.json';
}

async function readSnapshot(env: ChangelogEnv) {
  if (!env.DOWNLOADS) return undefined;
  const object = await env.DOWNLOADS.get(snapshotKey(env));
  if (!object) return undefined;
  try {
    return snapshotPayload(JSON.parse(await object.text()));
  } catch {
    return undefined;
  }
}

async function writeSnapshot(env: ChangelogEnv, payload: ChangelogResponse) {
  if (!env.DOWNLOADS) throw new SnapshotStoreError('Changelog snapshot storage is not configured');
  try {
    await env.DOWNLOADS.put(snapshotKey(env), JSON.stringify(payload), {
      httpMetadata: { contentType: 'application/json; charset=utf-8' },
    });
  } catch (error) {
    throw new SnapshotStoreError(error instanceof Error ? error.message : 'Changelog snapshot write failed');
  }
}

export async function syncChangelogSnapshot(env: ChangelogEnv) {
  const payload = await readChangelog(env);
  await writeSnapshot(env, payload);
  return payload;
}

async function syncAfterMutation(env: ChangelogEnv, request: Request) {
  try {
    await syncChangelogSnapshot(env);
    await clearCachedChangelog(request);
  } catch (error) {
    console.warn(`Meridian changelog: post-mutation snapshot sync failed (${error instanceof Error ? error.name : 'unknown error'}).`);
  }
}

async function readJson(request: Request) {
  const length = Number(request.headers.get('content-length') ?? 0);
  if (length > 4096) throw apiError(413, 'payload_too_large', 'The change is too large.');
  if (!request.headers.get('content-type')?.toLowerCase().includes('application/json')) {
    throw apiError(415, 'unsupported_media_type', 'Send JSON.');
  }
  try {
    const value: unknown = await request.json();
    if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('not an object');
    return value as Record<string, unknown>;
  } catch (error) {
    if (error instanceof Response) throw error;
    throw apiError(400, 'invalid_json', 'Send a valid JSON object.');
  }
}

function cleanText(value: unknown) {
  return typeof value === 'string' ? value.trim().replace(/\s+/g, ' ') : '';
}

function lane(value: unknown) {
  return changelogLanes.find((laneName) => laneName === value);
}

function priority(value: unknown) {
  return changelogPriorities.find((priorityName) => priorityName === value);
}

function validTitle(value: unknown) {
  const title = cleanText(value);
  return title.length >= 3 && title.length <= 160 ? title : undefined;
}

function createInput(body: Record<string, unknown>): CreateChangelogItemInput {
  const title = validTitle(body.title);
  if (!title) throw apiError(400, 'invalid_title', 'Use a title between 3 and 160 characters.');
  const laneName = body.lane === undefined ? 'planned' : lane(body.lane);
  if (!laneName) throw apiError(400, 'invalid_lane', 'Choose planned, building, or shipped.');
  const priorityName = body.priority === undefined ? 'none' : priority(body.priority);
  if (!priorityName) throw apiError(400, 'invalid_priority', 'Choose a valid priority.');
  return { title, lane: laneName, priority: priorityName };
}

function updateInput(body: Record<string, unknown>): UpdateChangelogItemInput {
  const input: UpdateChangelogItemInput = {};
  if ('title' in body) {
    const title = validTitle(body.title);
    if (!title) throw apiError(400, 'invalid_title', 'Use a title between 3 and 160 characters.');
    input.title = title;
  }
  if ('lane' in body) {
    const laneName = lane(body.lane);
    if (!laneName) throw apiError(400, 'invalid_lane', 'Choose planned, building, or shipped.');
    input.lane = laneName;
  }
  if ('priority' in body) {
    const priorityName = priority(body.priority);
    if (!priorityName) throw apiError(400, 'invalid_priority', 'Choose a valid priority.');
    input.priority = priorityName;
  }
  if (!Object.keys(input).length) throw apiError(400, 'empty_update', 'Send at least one change.');
  return input;
}

function validIssueId(id: string) {
  return /^[A-Za-z0-9-]{4,80}$/.test(id);
}

async function tokenMatches(received: string, expected: string) {
  const [receivedHash, expectedHash] = await Promise.all([
    crypto.subtle.digest('SHA-256', encoder.encode(received)),
    crypto.subtle.digest('SHA-256', encoder.encode(expected)),
  ]);
  const a = new Uint8Array(receivedHash);
  const b = new Uint8Array(expectedHash);
  if (a.length !== b.length) return false;
  let difference = 0;
  for (let index = 0; index < a.length; index += 1) difference |= a[index] ^ b[index];
  return difference === 0;
}

async function authorize(request: Request, env: ChangelogEnv) {
  if (!env.CHANGELOG_ADMIN_TOKEN) return { response: apiError(503, 'admin_not_configured', 'Owner access is not configured.') } as const;
  const header = request.headers.get('authorization');
  const token = header?.match(/^Bearer (.+)$/i)?.[1]?.trim() ?? '';
  if (!token || !(await tokenMatches(token, env.CHANGELOG_ADMIN_TOKEN))) {
    return { response: apiError(401, 'unauthorized', 'Owner access required.') } as const;
  }
  return { response: undefined } as const;
}

async function cachedChangelog(request: Request, env: ChangelogEnv, ctx: WorkerContext) {
  const key = cacheKey(request);
  const cache = edgeCache();
  const ttl = cacheSeconds(env);
  if (cache && ttl > 0) {
    try {
      const cached = await cache.match(key);
      if (cached) {
        const headers = new Headers(cached.headers);
        headers.set('X-Meridian-Cache', 'hit');
        headers.set('Cache-Control', 'private, no-cache');
        return new Response(cached.body, { status: cached.status, statusText: cached.statusText, headers });
      }
    } catch {
    }
  }

  try {
    const generation = cacheGeneration;
    const payload = await readSnapshot(env);
    if (!payload) return apiError(503, 'changelog_not_ready', 'The public changelog snapshot is not ready.');
    const headers = new Headers();
    headers.set('Cache-Control', 'private, no-cache');
    headers.set('X-Meridian-Cache', 'miss');
    const response = json(payload, { headers });
    if (cache && ttl > 0) {
      const storedHeaders = new Headers(headers);
      storedHeaders.set('Cache-Control', `public, max-age=${ttl}, s-maxage=${ttl}`);
      if (generation === cacheGeneration) ctx.waitUntil(cache.put(key, json(payload, { headers: storedHeaders })));
    }
    return response;
  } catch {
    return apiError(502, 'snapshot_unavailable', 'The public changelog snapshot is unavailable.');
  }
}

function methodNotAllowed(allow: string) {
  return apiError(405, 'method_not_allowed', `Use ${allow}.`);
}

export async function handleChangelogApi(request: Request, env: ChangelogEnv, ctx: WorkerContext): Promise<Response> {
  const url = new URL(request.url);
  const pathname = url.pathname.replace(/\/$/, '') || '/';

  if (pathname === apiPath) {
    if (request.method !== 'GET') return methodNotAllowed('GET');
    return cachedChangelog(request, env, ctx);
  }

  if (pathname === `${apiPath}/admin`) {
    if (request.method !== 'GET') return methodNotAllowed('GET');
    const auth = await authorize(request, env);
    return auth.response ?? json({ ok: true });
  }

  if (pathname === `${apiPath}/sync`) {
    if (request.method !== 'POST') return methodNotAllowed('POST');
    const auth = await authorize(request, env);
    if (auth.response) return auth.response;
    try {
      const payload = await syncChangelogSnapshot(env);
      await clearCachedChangelog(request);
      return json({ ok: true, generatedAt: payload.generatedAt, itemCount: payload.items.length });
    } catch (error) {
      if (error instanceof Response) return error;
      return serviceError(error);
    }
  }

  if (pathname === `${apiPath}/items`) {
    if (request.method !== 'POST') return methodNotAllowed('POST');
    const auth = await authorize(request, env);
    if (auth.response) return auth.response;
    try {
      const input = createInput(await readJson(request));
      const item: ChangelogItem = await createChangelogItem(env, input);
      await syncAfterMutation(env, request);
      return json({ item }, { status: 201 });
    } catch (error) {
      if (error instanceof Response) return error;
      return serviceError(error);
    }
  }

  const itemMatch = pathname.match(/^\/api\/changelog\/items\/([^/]+)$/);
  if (itemMatch) {
    if (request.method !== 'PATCH') return methodNotAllowed('PATCH');
    const auth = await authorize(request, env);
    if (auth.response) return auth.response;
    const id = decodeURIComponent(itemMatch[1]);
    if (!validIssueId(id)) return apiError(400, 'invalid_issue', 'Choose a valid roadmap item.');
    try {
      const input = updateInput(await readJson(request));
      const item = await updateChangelogItem(env, id, input);
      await syncAfterMutation(env, request);
      return json({ item });
    } catch (error) {
      if (error instanceof Response) return error;
      return serviceError(error);
    }
  }

  return apiError(404, 'not_found', 'Unknown changelog endpoint.');
}
