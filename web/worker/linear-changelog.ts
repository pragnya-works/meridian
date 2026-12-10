import type {
  ChangelogItem,
  ChangelogLane,
  ChangelogPriority,
  ChangelogResponse,
} from '../src/changelog-contract';

const linearApiUrl = 'https://api.linear.app/graphql';
const pageSize = 250;
const maxPages = 20;

export type LinearChangelogEnv = {
  LINEAR_API_KEY?: string;
  LINEAR_API_URL?: string;
  LINEAR_PROJECT_ID?: string;
  LINEAR_PROJECT_NAME?: string;
};

export class LinearServiceError extends Error {
  constructor(readonly kind: 'not_configured' | 'upstream' | 'wrong_project', message: string) {
    super(message);
    this.name = 'LinearServiceError';
  }
}

type LinearIssue = {
  id: string;
  identifier: string;
  title: string;
  priority: number;
  createdAt: string;
  updatedAt: string;
  completedAt: string | null;
  state: { type: string };
  project: { id: string } | null;
  projectMilestone: { id: string; name: string } | null;
  children: { nodes: { id: string }[] };
};

type GraphqlResponse<T> = {
  data?: T;
  errors?: unknown;
};

const issuesQuery = `
  query ChangelogIssues($projectId: ID!, $project: String!, $first: Int!, $after: String) {
    project(id: $project) { id name }
    issues(first: $first, after: $after, filter: { project: { id: { eq: $projectId } } }) {
      nodes {
        id
        identifier
        title
        priority
        createdAt
        updatedAt
        completedAt
        state { type }
        project { id }
        projectMilestone { id name }
        children(first: 100) {
          nodes { id }
        }
      }
      pageInfo { hasNextPage endCursor }
    }
  }
`;

function requiredConfig(env: LinearChangelogEnv) {
  if (!env.LINEAR_API_KEY || !env.LINEAR_PROJECT_ID || !env.LINEAR_PROJECT_NAME) {
    throw new LinearServiceError('not_configured', 'Linear sync is not configured');
  }
  return {
    apiKey: env.LINEAR_API_KEY,
    projectId: env.LINEAR_PROJECT_ID,
    projectName: env.LINEAR_PROJECT_NAME,
  };
}

async function linearRequest<T>(env: LinearChangelogEnv, query: string, variables: Record<string, unknown>): Promise<T> {
  const { apiKey } = requiredConfig(env);
  let response: Response;
  try {
    response = await fetch(env.LINEAR_API_URL ?? linearApiUrl, {
      method: 'POST',
      headers: {
        Accept: 'application/json',
        'Content-Type': 'application/json',
        Authorization: apiKey,
      },
      body: JSON.stringify({ operationName: query.match(/\bquery\s+(\w+)/)?.[1], query, variables }),
      signal: AbortSignal.timeout(10_000),
    });
  } catch {
    throw new LinearServiceError('upstream', 'Linear did not answer');
  }

  let body: GraphqlResponse<T>;
  try {
    body = await response.json() as GraphqlResponse<T>;
  } catch {
    throw new LinearServiceError('upstream', 'Linear returned an unreadable response');
  }
  if (!response.ok || body.errors || !body.data) throw new LinearServiceError('upstream', 'Linear returned an error');
  return body.data;
}

function laneForState(type: string): ChangelogLane {
  if (type === 'completed') return 'shipped';
  if (type === 'started') return 'building';
  return 'planned';
}

function priorityName(value: number): ChangelogPriority {
  if (value === 1) return 'urgent';
  if (value === 2) return 'high';
  if (value === 3) return 'medium';
  if (value === 4) return 'low';
  return 'none';
}

function visible(issue: LinearIssue) {
  return issue.state.type !== 'canceled' && issue.state.type !== 'duplicate';
}

function publicIssue(issue: LinearIssue): ChangelogItem {
  return {
    id: issue.id,
    identifier: issue.identifier,
    title: issue.title,
    lane: laneForState(issue.state.type),
    priority: priorityName(issue.priority),
    phase: issue.projectMilestone?.name ?? null,
    createdAt: issue.createdAt,
    updatedAt: issue.updatedAt,
    shippedAt: issue.completedAt,
  };
}

function createdFirst(first: ChangelogItem, second: ChangelogItem) {
  return Date.parse(second.createdAt) - Date.parse(first.createdAt);
}

type ChangelogIssuesPage = {
  project: { id: string; name: string } | null;
  issues: {
    nodes: LinearIssue[];
    pageInfo: { hasNextPage: boolean; endCursor: string | null };
  };
};

/**
 * The public changelog may only ever show the configured project. Linear's
 * filter does the selection; this check fails the sync, keeping the last
 * published snapshot, if the ID names another project or any issue from
 * outside it comes back.
 */
function ownProjectIssues(data: ChangelogIssuesPage, projectId: string, projectName: string) {
  if (data.project?.id !== projectId || data.project.name !== projectName) {
    throw new LinearServiceError('wrong_project', 'The configured Linear project is not the expected one');
  }
  if (data.issues.nodes.some((issue) => issue.project?.id !== projectId)) {
    throw new LinearServiceError('wrong_project', 'Linear returned an issue from another project');
  }
  return data.issues.nodes;
}

export async function readChangelog(env: LinearChangelogEnv): Promise<ChangelogResponse> {
  const { projectId, projectName } = requiredConfig(env);
  const issues: LinearIssue[] = [];
  let after: string | null = null;

  for (let page = 0; page < maxPages; page += 1) {
    const data: ChangelogIssuesPage = await linearRequest(env, issuesQuery, { projectId, project: projectId, first: pageSize, after });
    issues.push(...ownProjectIssues(data, projectId, projectName));
    if (!data.issues.pageInfo.hasNextPage) break;
    after = data.issues.pageInfo.endCursor;
    if (!after || page === maxPages - 1) throw new LinearServiceError('upstream', 'Linear returned too many issues');
  }

  const items = issues
    .filter(visible)
    .filter((issue) => issue.children.nodes.length === 0)
    .map(publicIssue)
    .sort(createdFirst);

  return { items, generatedAt: new Date().toISOString() };
}
