import type {
  ChangelogItem,
  ChangelogLane,
  ChangelogPriority,
  ChangelogResponse,
  CreateChangelogItemInput,
  UpdateChangelogItemInput,
} from '../src/changelog-contract';

const linearApiUrl = 'https://api.linear.app/graphql';
const pageSize = 250;
const maxPages = 20;

export type LinearChangelogEnv = {
  LINEAR_API_KEY?: string;
  LINEAR_API_URL?: string;
  LINEAR_TEAM_ID?: string;
  LINEAR_PROJECT_ID?: string;
};

export class LinearServiceError extends Error {
  constructor(readonly kind: 'not_configured' | 'upstream', message: string) {
    super(message);
    this.name = 'LinearServiceError';
  }
}

type WorkflowState = {
  id: string;
  name: string;
  type: string;
  position: number;
};

type LinearIssue = {
  id: string;
  identifier: string;
  title: string;
  priority: number;
  createdAt: string;
  updatedAt: string;
  completedAt: string | null;
  state: Pick<WorkflowState, 'id' | 'name' | 'type'>;
  projectMilestone: { id: string; name: string } | null;
  parent: { id: string; identifier: string; title: string } | null;
  children: { nodes: { id: string; state: Pick<WorkflowState, 'type'> }[] };
};

type GraphqlResponse<T> = {
  data?: T;
  errors?: unknown;
};

const issueFields = `
  id
  identifier
  title
  priority
  createdAt
  updatedAt
  completedAt
  state { id name type }
  projectMilestone { id name }
  parent { id identifier title }
  children(first: 100) {
    nodes { id state { type } }
  }
`;

const issuesQuery = `
  query ChangelogIssues($projectId: ID!, $first: Int!, $after: String) {
    issues(first: $first, after: $after, filter: { project: { id: { eq: $projectId } } }) {
      nodes {
        ${issueFields}
      }
      pageInfo { hasNextPage endCursor }
    }
  }
`;

const workflowQuery = `
  query ChangelogWorkflow($teamId: String!) {
    team(id: $teamId) {
      states(first: 100) {
        nodes { id name type position }
      }
    }
  }
`;

const createMutation = `
  mutation ChangelogCreateIssue($input: IssueCreateInput!) {
    issueCreate(input: $input) {
      success
      issue {
        ${issueFields}
      }
    }
  }
`;

const updateMutation = `
  mutation ChangelogUpdateIssue($id: String!, $input: IssueUpdateInput!) {
    issueUpdate(id: $id, input: $input) {
      success
      issue {
        ${issueFields}
      }
    }
  }
`;

function requiredConfig(env: LinearChangelogEnv) {
  if (!env.LINEAR_API_KEY || !env.LINEAR_TEAM_ID || !env.LINEAR_PROJECT_ID) {
    throw new LinearServiceError('not_configured', 'Linear sync is not configured');
  }
  return {
    apiKey: env.LINEAR_API_KEY,
    teamId: env.LINEAR_TEAM_ID,
    projectId: env.LINEAR_PROJECT_ID,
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
      body: JSON.stringify({ operationName: query.match(/\b(?:query|mutation)\s+(\w+)/)?.[1], query, variables }),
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

function priorityValue(priority: ChangelogPriority) {
  return { urgent: 1, high: 2, medium: 3, low: 4, none: 0 }[priority];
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
    stateName: issue.state.name,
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

export async function readChangelog(env: LinearChangelogEnv): Promise<ChangelogResponse> {
  const { projectId } = requiredConfig(env);
  const issues: LinearIssue[] = [];
  let after: string | null = null;

  for (let page = 0; page < maxPages; page += 1) {
    const data: {
      issues: {
        nodes: LinearIssue[];
        pageInfo: { hasNextPage: boolean; endCursor: string | null };
      };
    } = await linearRequest(env, issuesQuery, { projectId, first: pageSize, after });
    issues.push(...data.issues.nodes);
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

async function workflowStates(env: LinearChangelogEnv) {
  const { teamId } = requiredConfig(env);
  const data = await linearRequest<{ team: { states: { nodes: WorkflowState[] } } | null }>(env, workflowQuery, { teamId });
  return data.team?.states.nodes ?? [];
}

async function stateForLane(env: LinearChangelogEnv, lane: ChangelogLane) {
  const states = await workflowStates(env);
  const typeOrder: Record<ChangelogLane, string[]> = {
    planned: ['unstarted', 'backlog', 'triage'],
    building: ['started'],
    shipped: ['completed'],
  };
  for (const type of typeOrder[lane]) {
    const matches = states.filter((state) => state.type === type).sort((a, b) => a.position - b.position);
    if (matches[0]) return matches[0];
  }
  throw new LinearServiceError('upstream', `Linear has no ${lane} state`);
}

function normalizeMutationResult(payload: { success: boolean; issue: LinearIssue | null }): ChangelogItem {
  if (!payload.success || !payload.issue) throw new LinearServiceError('upstream', 'Linear did not save the issue');
  return publicIssue(payload.issue);
}

export async function createChangelogItem(env: LinearChangelogEnv, input: CreateChangelogItemInput): Promise<ChangelogItem> {
  const { teamId, projectId } = requiredConfig(env);
  const wantedTitle = input.title.trim().toLowerCase();
  const existing = (await readChangelog(env)).items.find((item) => item.title.trim().toLowerCase() === wantedTitle);
  if (existing) return existing;
  const state = await stateForLane(env, input.lane);
  const data = await linearRequest<{ issueCreate: { success: boolean; issue: LinearIssue | null } }>(env, createMutation, {
    input: {
      teamId,
      projectId,
      title: input.title,
      priority: priorityValue(input.priority),
      stateId: state.id,
    },
  });
  return normalizeMutationResult(data.issueCreate);
}

export async function updateChangelogItem(env: LinearChangelogEnv, id: string, input: UpdateChangelogItemInput): Promise<ChangelogItem> {
  const patch: Record<string, unknown> = {};
  if (input.title !== undefined) patch.title = input.title;
  if (input.priority !== undefined) patch.priority = priorityValue(input.priority);
  if (input.lane !== undefined) patch.stateId = (await stateForLane(env, input.lane)).id;

  const data = await linearRequest<{ issueUpdate: { success: boolean; issue: LinearIssue | null } }>(env, updateMutation, { id, input: patch });
  return normalizeMutationResult(data.issueUpdate);
}
