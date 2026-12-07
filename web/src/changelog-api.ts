import {
  changelogApiPath,
  type ChangelogErrorResponse,
  type ChangelogItem,
  type ChangelogResponse,
  type CreateChangelogItemInput,
  type UpdateChangelogItemInput,
} from './changelog-contract';

export const changelogQueryKey = ['changelog'] as const;

export class ChangelogApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = 'ChangelogApiError';
  }
}

async function parseResponse<T>(response: Response): Promise<T> {
  let body: ChangelogErrorResponse = {};
  try {
    body = await response.clone().json() as ChangelogErrorResponse;
  } catch {
  }
  if (!response.ok) {
    throw new ChangelogApiError(
      response.status,
      body.error?.code ?? 'request_failed',
      body.error?.message ?? 'The changelog request failed.',
    );
  }
  return body as T;
}

async function request<T>(path: string, init: RequestInit = {}) {
  const response = await fetch(path, {
    ...init,
    headers: {
      Accept: 'application/json',
      ...(init.body ? { 'Content-Type': 'application/json' } : {}),
      ...init.headers,
    },
  });
  return parseResponse<T>(response);
}

export async function fetchChangelog({ signal }: { signal?: AbortSignal } = {}) {
  return request<ChangelogResponse>(changelogApiPath, { signal });
}

function ownerHeaders(token: string) {
  return { Authorization: `Bearer ${token}` };
}

export async function authorizeChangelogOwner(token: string, { signal }: { signal?: AbortSignal } = {}) {
  return request<{ ok: true }>(`${changelogApiPath}/admin`, { headers: ownerHeaders(token), signal });
}

export async function createChangelogItem(input: CreateChangelogItemInput, token: string) {
  return request<{ item: ChangelogItem }>(`${changelogApiPath}/items`, {
    method: 'POST',
    headers: ownerHeaders(token),
    body: JSON.stringify(input),
  });
}

export async function updateChangelogItem(id: string, input: UpdateChangelogItemInput, token: string) {
  return request<{ item: ChangelogItem }>(`${changelogApiPath}/items/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    headers: ownerHeaders(token),
    body: JSON.stringify(input),
  });
}
