import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';

const projectId = '55a9cb11-362e-4f0c-b3b5-91641cbda6e6';
const teamId = '45e2a9f7-3df3-40f1-9041-5e550ece14a3';
const adminToken = 'test-admin-token';
const workerPort = 4192;

const states = [
  { id: 'state-review', name: 'In Review', type: 'started', position: 1002 },
  { id: 'state-canceled', name: 'Canceled', type: 'canceled', position: 4 },
  { id: 'state-progress', name: 'In Progress', type: 'started', position: 2 },
  { id: 'state-todo', name: 'Todo', type: 'unstarted', position: 1 },
  { id: 'state-duplicate', name: 'Duplicate', type: 'duplicate', position: 5 },
  { id: 'state-backlog', name: 'Backlog', type: 'backlog', position: 0 },
  { id: 'state-done', name: 'Done', type: 'completed', position: 3 },
];

function issue({ id, identifier, title, priority = 3, state = 'state-todo', phase = 'Phase 1: Complete coding workspace', parent = null, children = [], createdAt = '2026-12-01T10:00:00.000Z', updatedAt = '2026-12-06T10:00:00.000Z', completedAt = null }) {
  return { id, identifier, title, priority, state, phase, parent, children, createdAt, updatedAt, completedAt };
}

function initialIssues() {
  return [
    issue({
      id: 'issue-terminal',
      identifier: 'PRA-47',
      title: 'Integrated PTY terminal',
      priority: 2,
      parent: { id: 'issue-phase', identifier: 'PRA-46', title: 'Phase 1 — Complete coding workspace' },
      createdAt: '2026-12-04T10:00:00.000Z',
    }),
    issue({
      id: 'issue-git',
      identifier: 'PRA-48',
      title: 'Git operations and pull request lifecycle',
      priority: 2,
      parent: { id: 'issue-phase', identifier: 'PRA-46', title: 'Phase 1 — Complete coding workspace' },
      createdAt: '2026-12-03T10:00:00.000Z',
    }),
    issue({
      id: 'issue-rewind',
      identifier: 'PRA-49',
      title: 'Conversation and filesystem rewind',
      parent: { id: 'issue-phase', identifier: 'PRA-46', title: 'Phase 1 — Complete coding workspace' },
      createdAt: '2026-12-02T10:00:00.000Z',
    }),
    issue({
      id: 'issue-lifecycle',
      identifier: 'PRA-50',
      title: 'Worktree lifecycle scripts',
      parent: { id: 'issue-phase', identifier: 'PRA-46', title: 'Phase 1 — Complete coding workspace' },
      createdAt: '2026-12-01T10:00:00.000Z',
    }),
    issue({
      id: 'issue-approvals',
      identifier: 'PRA-41',
      title: 'Command approval controls',
      priority: 2,
      state: 'state-done',
      phase: 'Preview foundations',
      createdAt: '2026-11-20T10:00:00.000Z',
      updatedAt: '2026-12-01T10:00:00.000Z',
      completedAt: '2026-12-01T10:00:00.000Z',
    }),
    issue({
      id: 'issue-phase',
      identifier: 'PRA-46',
      title: 'Phase 1 — Complete coding workspace',
      children: ['issue-terminal', 'issue-git', 'issue-rewind', 'issue-lifecycle'],
      createdAt: '2026-11-28T10:00:00.000Z',
    }),
    issue({
      id: 'issue-canceled',
      identifier: 'PRA-42',
      title: 'Canceled experiment',
      state: 'state-canceled',
    }),
  ];
}

let issues = initialIssues();
let holdMutations = false;
let failNextMutation = false;
let mutationWaiters = [];
let mutationArrivedWaiters = [];
let created = 0;
const requests = [];

function stateFor(id) {
  return states.find((state) => state.id === id) ?? states.find((state) => state.id === 'state-todo');
}

function issueNode(record) {
  const state = stateFor(record.state);
  return {
    id: record.id,
    identifier: record.identifier,
    title: record.title,
    priority: record.priority,
    createdAt: record.createdAt,
    updatedAt: record.updatedAt,
    completedAt: record.completedAt,
    state: { id: state.id, name: state.name, type: state.type },
    projectMilestone: record.phase ? { id: `milestone-${record.phase}`, name: record.phase } : null,
    parent: record.parent,
    children: {
      nodes: record.children.map((childId) => {
        const child = issues.find((entry) => entry.id === childId);
        return { id: childId, state: { type: child ? stateFor(child.state).type : 'unstarted' } };
      }),
    },
  };
}

function sendJson(response, status, body) {
  response.writeHead(status, { 'content-type': 'application/json; charset=utf-8' });
  response.end(JSON.stringify(body));
}

async function held() {
  if (!holdMutations) return;
  for (const resolve of mutationArrivedWaiters.splice(0)) resolve();
  await new Promise((resolve) => mutationWaiters.push(resolve));
}

function graphqlError(message) {
  return { errors: [{ message }] };
}

async function graphql(request, response, body) {
  const operation = body.operationName ?? '';
  const variables = body.variables ?? {};
  requests.push({ operation, at: new Date().toISOString() });

  if (operation === 'ChangelogIssues') {
    const matches = variables.projectId === projectId ? issues : [];
    const first = Math.min(variables.first ?? 250, matches.length);
    sendJson(response, 200, {
      data: {
        issues: {
          nodes: matches.slice(0, first).map(issueNode),
          pageInfo: { hasNextPage: matches.length > first, endCursor: null },
        },
      },
    });
    return;
  }

  if (operation === 'ChangelogWorkflow') {
    sendJson(response, 200, { data: { team: { states: { nodes: states } } } });
    return;
  }

  if (operation === 'ChangelogCreateIssue') {
    await held();
    if (failNextMutation) {
      failNextMutation = false;
      sendJson(response, 200, graphqlError('held failure'));
      return;
    }
    const input = variables.input ?? {};
    created += 1;
    const now = new Date().toISOString();
    const record = issue({
      id: `issue-created-${created}`,
      identifier: `PRA-${90 + created}`,
      title: input.title,
      priority: input.priority ?? 0,
      state: input.stateId ?? 'state-todo',
      phase: null,
      createdAt: now,
      updatedAt: now,
      completedAt: input.stateId === 'state-done' ? now : null,
    });
    issues.unshift(record);
    sendJson(response, 200, { data: { issueCreate: { success: true, issue: issueNode(record) } } });
    return;
  }

  if (operation === 'ChangelogUpdateIssue') {
    await held();
    if (failNextMutation) {
      failNextMutation = false;
      sendJson(response, 200, graphqlError('held failure'));
      return;
    }
    const record = issues.find((entry) => entry.id === variables.id || entry.identifier === variables.id);
    if (!record) {
      sendJson(response, 200, graphqlError('Issue not found'));
      return;
    }
    const input = variables.input ?? {};
    if (input.title !== undefined) record.title = input.title;
    if (input.priority !== undefined) record.priority = input.priority;
    if (input.stateId !== undefined) {
      record.state = input.stateId;
      record.completedAt = stateFor(input.stateId).type === 'completed' ? new Date().toISOString() : null;
    }
    record.updatedAt = new Date().toISOString();
    sendJson(response, 200, { data: { issueUpdate: { success: true, issue: issueNode(record) } } });
    return;
  }

  sendJson(response, 200, graphqlError(`Unexpected operation ${operation}`));
}

async function control(request, response, pathname) {
  if (pathname === '/reset' && request.method === 'POST') {
    issues = initialIssues();
    holdMutations = false;
    failNextMutation = false;
    for (const resolve of mutationWaiters.splice(0)) resolve();
    for (const resolve of mutationArrivedWaiters.splice(0)) resolve();
    requests.length = 0;
    created = 0;
    sendJson(response, 200, { ok: true });
    return true;
  }
  if (pathname === '/hold' && request.method === 'POST') {
    holdMutations = true;
    sendJson(response, 200, { ok: true });
    return true;
  }
  if (pathname === '/release' && request.method === 'POST') {
    if (holdMutations && mutationWaiters.length === 0) {
      await new Promise((resolve) => mutationArrivedWaiters.push(resolve));
    }
    holdMutations = false;
    for (const resolve of mutationWaiters.splice(0)) resolve();
    await new Promise((resolve) => setImmediate(resolve));
    sendJson(response, 200, { ok: true });
    return true;
  }
  if (pathname === '/fail-next' && request.method === 'POST') {
    failNextMutation = true;
    sendJson(response, 200, { ok: true });
    return true;
  }
  if (pathname === '/state' && request.method === 'GET') {
    sendJson(response, 200, { issues, requests });
    return true;
  }
  return false;
}

const server = createServer((request, response) => {
  const chunks = [];
  request.on('data', (chunk) => chunks.push(chunk));
  request.on('end', async () => {
    const pathname = new URL(request.url ?? '/', 'http://127.0.0.1').pathname;
    if (await control(request, response, pathname)) return;
    if (pathname !== '/graphql' || request.method !== 'POST') {
      sendJson(response, 404, { error: 'not found' });
      return;
    }
    try {
      await graphql(request, response, JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}'));
    } catch (error) {
      sendJson(response, 500, { error: error instanceof Error ? error.message : 'fake Linear failure' });
    }
  });
});

await new Promise((resolve, reject) => {
  server.once('error', reject);
  server.listen(0, '127.0.0.1', resolve);
});

const linearPort = server.address().port;
const stateDirectory = fileURLToPath(new URL('../.wrangler/', import.meta.url));
await mkdir(stateDirectory, { recursive: true });
await writeFile(new URL('../.wrangler/fake-linear.json', import.meta.url), JSON.stringify({ port: linearPort, adminToken }));
const envFile = new URL('../.wrangler/test.env', import.meta.url);
await writeFile(envFile, [
  'LINEAR_API_KEY=test-linear-key',
  `LINEAR_API_URL=http://127.0.0.1:${linearPort}/graphql`,
  `CHANGELOG_ADMIN_TOKEN=${adminToken}`,
  '',
].join('\n'));

const wrangler = spawn('pnpm', [
  'exec', 'wrangler', 'dev',
  '--ip', '127.0.0.1',
  '--port', String(workerPort),
  '--inspector-port', '0',
  '--env-file', fileURLToPath(envFile),
  '--log-level', 'error',
], { stdio: ['ignore', 'inherit', 'inherit'] });

let stopping = false;
function shutdown() {
  if (stopping) return;
  stopping = true;
  wrangler.kill('SIGTERM');
  server.close();
  setTimeout(() => process.exit(0), 200).unref();
}
process.on('SIGTERM', shutdown);
process.on('SIGINT', shutdown);
wrangler.on('exit', (code) => {
  if (!stopping) process.exit(code ?? 1);
});
