import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';

const projectId = '55a9cb11-362e-4f0c-b3b5-91641cbda6e6';
const otherProjectId = '0d5c3e1a-7b2f-4c6e-9a18-3f4b5c6d7e8f';
const adminToken = 'test-admin-token';
const workerPort = 4192;

const states = [
  { id: 'state-canceled', type: 'canceled' },
  { id: 'state-progress', type: 'started' },
  { id: 'state-todo', type: 'unstarted' },
  { id: 'state-duplicate', type: 'duplicate' },
  { id: 'state-done', type: 'completed' },
];

function issue({ id, identifier, title, priority = 3, state = 'state-todo', project = projectId, phase = 'Phase 1: Complete coding workspace', children = [], createdAt = '2026-12-01T10:00:00.000Z', updatedAt = '2026-12-06T10:00:00.000Z', completedAt = null }) {
  return { id, identifier, title, priority, state, project, phase, children, createdAt, updatedAt, completedAt };
}

function initialIssues() {
  return [
    issue({
      id: 'issue-terminal',
      identifier: 'PRA-47',
      title: 'Integrated PTY terminal',
      priority: 2,
      createdAt: '2026-12-04T10:00:00.000Z',
    }),
    issue({
      id: 'issue-git',
      identifier: 'PRA-48',
      title: 'Git operations and pull request lifecycle',
      priority: 2,
      createdAt: '2026-12-03T10:00:00.000Z',
    }),
    issue({
      id: 'issue-rewind',
      identifier: 'PRA-49',
      title: 'Conversation and filesystem rewind',
      createdAt: '2026-12-02T10:00:00.000Z',
    }),
    issue({
      id: 'issue-lifecycle',
      identifier: 'PRA-50',
      title: 'Worktree lifecycle scripts',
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
      id: 'issue-other-project',
      identifier: 'PRA-60',
      title: 'Another project billing page',
      state: 'state-done',
      project: otherProjectId,
      phase: null,
      createdAt: '2026-12-05T10:00:00.000Z',
      completedAt: '2026-12-06T10:00:00.000Z',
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
const requests = [];
const projectNames = { [projectId]: 'Meridian', [otherProjectId]: 'Another project' };
// Fault injection: a filter Linear ignores, or a renamed project.
let ignoreProjectFilter = false;
let projectNameOverride = null;

function stateType(id) {
  return states.find((state) => state.id === id)?.type ?? 'unstarted';
}

function issueNode(record) {
  return {
    id: record.id,
    identifier: record.identifier,
    title: record.title,
    priority: record.priority,
    createdAt: record.createdAt,
    updatedAt: record.updatedAt,
    completedAt: record.completedAt,
    state: { type: stateType(record.state) },
    project: { id: record.project },
    projectMilestone: record.phase ? { id: `milestone-${record.phase}`, name: record.phase } : null,
    children: { nodes: record.children.map((id) => ({ id })) },
  };
}

function sendJson(response, status, body) {
  response.writeHead(status, { 'content-type': 'application/json; charset=utf-8' });
  response.end(JSON.stringify(body));
}

async function graphql(request, response, body) {
  const operation = body.operationName ?? '';
  const variables = body.variables ?? {};
  requests.push({ operation, projectId: variables.projectId, project: variables.project, at: new Date().toISOString() });

  if (operation === 'ChangelogIssues') {
    const name = projectNames[variables.project];
    if (!name) {
      sendJson(response, 200, { data: null, errors: [{ message: 'Entity not found: Project' }] });
      return;
    }
    const matches = ignoreProjectFilter ? issues : issues.filter((record) => record.project === variables.projectId);
    const first = Math.min(variables.first ?? 250, matches.length);
    sendJson(response, 200, {
      data: {
        project: { id: variables.project, name: variables.project === projectId && projectNameOverride ? projectNameOverride : name },
        issues: {
          nodes: matches.slice(0, first).map(issueNode),
          pageInfo: { hasNextPage: matches.length > first, endCursor: null },
        },
      },
    });
    return;
  }

  sendJson(response, 200, { errors: [{ message: `Unexpected operation ${operation}` }] });
}

async function control(request, response, pathname) {
  if (pathname === '/reset' && request.method === 'POST') {
    issues = initialIssues();
    requests.length = 0;
    ignoreProjectFilter = false;
    projectNameOverride = null;
    sendJson(response, 200, { ok: true });
    return true;
  }
  if (pathname === '/ignore-project-filter' && request.method === 'POST') {
    ignoreProjectFilter = true;
    sendJson(response, 200, { ok: true });
    return true;
  }
  if (pathname === '/rename-project' && request.method === 'POST') {
    projectNameOverride = 'Edward';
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
