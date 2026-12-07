import {
  changelogApiPath,
  type ChangelogErrorResponse,
  type ChangelogResponse,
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

export async function fetchChangelog({ signal }: { signal?: AbortSignal } = {}) {
  const response = await fetch(changelogApiPath, {
    signal,
    headers: { Accept: 'application/json' },
  });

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
  return body as ChangelogResponse;
}
