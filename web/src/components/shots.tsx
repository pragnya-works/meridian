import { useEffect, useState, type CSSProperties, type ReactNode } from 'react';
import { CodeBlock } from '@aicss/react/code-block';
import { cn } from '@/lib/utils';
import { Icon, type IconName } from './icons';
import { Elapsed, FakeCursor, LoaderGrid, RollingDigits, Shimmer, SuccessCheck, ThinkingStates, useSequence } from './motion';
import { ProviderIcon, providerIcons } from './provider-icon';

export type ShotProps = { live: boolean };

function Row({ icon, label, shown = true, detail, children }: { icon: IconName; label: string; shown?: boolean; detail?: boolean; children?: ReactNode }) {
  return (
    <div className={cn('g-row', !shown && 'is-hidden')} data-detail={detail || undefined}>
      <Icon name={icon} size={14} className="g-row-icon" />
      <span className="g-row-label">{label}</span>
      {children}
    </div>
  );
}

function checkState(on: boolean, live: boolean) {
  if (!on) return 'out' as const;
  return live ? 'in' as const : 'still' as const;
}

function useTyped(value: string, active: boolean, duration: number) {
  const [count, setCount] = useState(0);
  useEffect(() => {
    setCount(0);
    if (!active) return;
    let typed = 0;
    const timer = window.setInterval(() => {
      typed += 1;
      setCount(typed);
      if (typed >= value.length) window.clearInterval(timer);
    }, duration / value.length);
    return () => window.clearInterval(timer);
  }, [active, value, duration]);
  return value.slice(0, count);
}

const runSteps = [600, 800, 800, 1000, 5600] as const;
const runStates = ['Working', 'Writing the summary', 'Checking the diff'] as const;

export function LiveRunShot({ live }: ShotProps) {
  const step = useSequence(runSteps, live);
  return (
    <div className="g-panel v-run">
      <p className="g-bubble">Add a request ID to every response.</p>
      <div className="g-rail">
        <Row icon="brain" label="Thought for 4s" detail><Icon name="caret-right" size={10} className="g-caret" /></Row>
        <Row icon="terminal" label="Ran" shown={step >= 1}><code className="g-chip">rg --files src</code></Row>
        <Row icon="terminal" label="Ran" shown={step >= 2} detail><code className="g-chip">rg -n request_id src</code></Row>
        <Row icon="terminal" label="Ran" shown={step >= 3}>
          <code className="g-chip">cargo test</code>
          <span className="g-pass"><SuccessCheck state={checkState(step >= 3, live && step === 3)} size={11} />42 passed</span>
        </Row>
        <div className={cn('g-row g-live', step < 4 && 'is-hidden')}>
          <LoaderGrid live={live} />
          <ThinkingStates states={runStates} live={live && step === 4} />
          <Elapsed live={live && step === 4} from={14} />
        </div>
      </div>
    </div>
  );
}

const approveSteps = [2600, 800, 300, 2800] as const;

export function ApprovalShot({ live }: ShotProps) {
  const step = useSequence(approveSteps, live, 0);
  const allowed = step === 3;
  return (
    <div className="v-approve" data-step={step}>
      <div className="v-stack">
        <div className="g-panel g-approval" data-hidden={allowed}>
          <div className="g-approval-head">
            <Icon name="shield-check" size={14} />
            <strong>Approval needed</strong>
            <span>Command</span>
          </div>
          <code className="g-command">cargo test --workspace</code>
          <div className="g-actions">
            <span className="g-btn g-btn-primary" data-pressed={step === 2}>
              <Icon name="check" size={11} />Allow
              <FakeCursor className="v-approve-cursor" />
            </span>
            <span className="g-btn g-btn-outline">Allow for session</span>
            <span className="g-btn g-btn-ghost">Always allow</span>
            <span className="g-btn g-btn-danger">Decline</span>
          </div>
        </div>
        <div className="g-panel g-allowed" data-hidden={!allowed}>
          <SuccessCheck state={checkState(allowed, live)} size={13} />
          <span>Allowed</span>
          <code>cargo test --workspace</code>
        </div>
      </div>
      <div className="g-status">
        {allowed ? (
          <><LoaderGrid live={live} /><Shimmer>Running</Shimmer></>
        ) : (
          <><i className="g-dot g-dot-warn" /><span className="g-warn-text">Waiting for your approval</span><Elapsed live={live} from={14} /></>
        )}
      </div>
    </div>
  );
}

const questionSteps = [1400, 650, 700, 650, 650, 450, 2400] as const;
const cacheLifetimes = ['Five minutes', 'One hour', 'Until the index changes'];
const cachedRoutes = ['/search', '/suggest', '/related'];

export function QuestionShot({ live }: ShotProps) {
  const step = useSequence(questionSteps, live, 0);
  const second = step >= 2;
  const sent = step === 6;
  const checked = [step >= 3, step >= 4, false];
  return (
    <div className="v-question">
      <div className="v-stack">
        <div className="q-card" data-hidden={sent}>
          <div className="q-head">
            <span className="q-label"><Icon name="question" size={13} />Agent question</span>
            <span className="q-count"><RollingDigits value={second ? '2' : '1'} /> of 2</span>
          </div>
          <div className="q-viewport">
            <div className="q-track" data-second={second}>
              <div className="q-item">
                <p className="q-title">How long should cached results live?</p>
                <ul className="q-options">
                  {cacheLifetimes.map((option, index) => (
                    <li key={option} data-on={index === 1 && step >= 1}><span className="q-radio" />{option}</li>
                  ))}
                </ul>
              </div>
              <div className="q-item">
                <p className="q-title">Which routes should use it?</p>
                <ul className="q-options">
                  {cachedRoutes.map((route, index) => (
                    <li key={route} data-on={checked[index]}>
                      <span className="q-check">
                        <svg viewBox="0 0 10.1668 10.1668" aria-hidden="true"><path d="M1 5.52L3.92 9.17L9.17 1" /></svg>
                      </span>
                      <code>{route}</code>
                    </li>
                  ))}
                </ul>
              </div>
            </div>
          </div>
          <div className="q-foot">
            <span className="q-skip">Skip request</span>
            <span className="q-send" data-pressed={step === 5}>Send answers</span>
          </div>
        </div>
        <div className="q-sent" data-hidden={!sent}>
          <SuccessCheck state={checkState(sent, live)} size={12} />Answers sent
        </div>
      </div>
    </div>
  );
}

const queueSteps = [1500, 1500, 450, 3000] as const;
const queueMessage = 'Add a test for missing IDs';

export function QueueShot({ live }: ShotProps) {
  const step = useSequence(queueSteps, live);
  const typed = useTyped(queueMessage, live && step === 1, 1300);
  const draft = step === 1 ? typed : step === 2 ? queueMessage : '';
  return (
    <div className="v-queue">
      <div className="g-status">
        <LoaderGrid live={live} />
        <Shimmer>Working</Shimmer>
        <Elapsed live={live} from={41} />
      </div>
      <ul className="g-queue">
        <li><Icon name="stack-plus" size={13} /><span>Update the README for the new flag</span><span className="g-tag">Queued</span></li>
        <li><Icon name="stack-plus" size={13} /><span>Then run clippy and fix the warnings</span><span className="g-tag">Queued</span></li>
        <li className={cn('t-toast', step === 3 && 'is-open')}><Icon name="stack-plus" size={13} /><span>{queueMessage}</span><span className="g-tag">Queued</span></li>
      </ul>
      <div className="g-tray">
      <div className="g-composer">
        <div className="g-composer-text">
          {draft ? <>{draft}{step === 1 && <i className="g-text-caret" />}</> : <span className="g-placeholder">Send a follow-up</span>}
        </div>
        <div className="g-composer-bar">
          <span className="g-pick"><ProviderIcon src={providerIcons.codex} size={12} /></span>
          <span className="g-pick">GPT-5.5</span>
          <span className="g-pick"><Icon name="brain" size={12} />High</span>
          <span className="g-send" data-pressed={step === 2}><Icon name="stack-plus" size={13} /></span>
        </div>
      </div>
        <div className="g-tray-row"><span className="g-pick"><Icon name="shield-check" size={12} />Auto</span><span className="g-pick"><Icon name="list-checks" size={12} />Plan</span></div>
      </div>
      <p className="g-hint"><span><kbd>Return</kbd> to queue</span><span><kbd>⌘ Return</kbd> to steer</span></p>
    </div>
  );
}

const treeSteps = [1300, 700, 1500, 2600] as const;

export function WorktreeShot({ live }: ShotProps) {
  const step = useSequence(treeSteps, live);
  return (
    <div className="v-tree" data-step={step}>
      <div className="l-toggle-row">
        <span className="l-pick"><Icon name="git-branch" size={13} />Worktree</span>
        <span className={cn('t-toggle', live && 'is-init')} data-on={step >= 1}><span className="t-toggle-thumb" /></span>
      </div>
      <svg className="v-tree-graph" viewBox="0 0 300 112" aria-hidden="true">
        <path className="tree-line tree-main" d="M8 84H292" />
        <path className="tree-line tree-branch" d="M112 84C148 84 140 34 176 34H292" pathLength="1" />
        {[40, 76, 112].map((x) => <circle key={x} className="tree-commit" cx={x} cy={84} r={6} />)}
        {[216, 256].map((x, index) => (
          <circle key={x} className="tree-commit tree-commit-branch" cx={x} cy={34} r={6} style={{ '--commit-delay': `${index * 120}ms` } as CSSProperties} />
        ))}
      </svg>
      <ul className="v-tree-legend">
        <li><i className="legend-main" /><code>main</code><span>Original checkout</span></li>
        <li><i className="legend-branch" /><code>meridian/thr_7f3a</code><span>The thread's worktree</span></li>
      </ul>
    </div>
  );
}

const diffSteps = [700, 900, 1300, 3400] as const;
const hunk = [
  { tone: 'ctx', text: ' pub struct SearchCache {' },
  { tone: 'del', text: '-    entries: HashMap<String, Hits>,' },
  { tone: 'add', text: '+    entries: LruCache<String, Hits>,' },
  { tone: 'add', text: '+    ttl: Duration,' },
  { tone: 'ctx', text: ' }' },
] as const;

export function DiffShot({ live }: ShotProps) {
  const step = useSequence(diffSteps, live);
  return (
    <div className="v-diff" data-step={step}>
      <div className="g-panel g-changes">
        <div className="g-changes-head">
          <Icon name="pencil" size={13} />
          <strong>2 files changed</strong>
          <span className="g-add">+22</span>
          <span className="g-del">-7</span>
          <Icon name="caret-down" size={10} className="g-caret" />
        </div>
        <ul className="g-files">
          <li className="g-file">
            <div className="g-file-row"><code>src/cache.rs</code><span className="g-add">+18</span><span className="g-del">-4</span></div>
            <div className="g-hunk">
              <div className="g-hunk-inner">
                <pre>{hunk.map((line) => <span key={line.text} className={`hunk-${line.tone}`}>{line.text}</span>)}</pre>
              </div>
            </div>
          </li>
          <li className="g-file">
            <div className="g-file-row"><code>Cargo.toml</code><span className="g-add">+4</span><span className="g-del">-3</span></div>
          </li>
        </ul>
      </div>
      <div className="g-status g-checkpoint">
        <SuccessCheck state={checkState(step === 3, live)} size={12} />
        <span>Git checkpoint captured</span>
        <code>main</code>
      </div>
    </div>
  );
}

const modelSteps = [1500, 1500, 1000, 3000] as const;

export function ModelShot({ live }: ShotProps) {
  const step = useSequence(modelSteps, live);
  const anthropic = step >= 1;
  return (
    <div className="g-panel v-model">
      <div className="v-model-head">
        <strong>Add custom model</strong>
        <span>Runs through OpenCode on the Meridian host.</span>
      </div>
      <span className="g-label">API compatibility</span>
      <div className="g-segment" data-second={anthropic}>
        <span className="g-segment-pill" aria-hidden="true" />
        <span data-on={!anthropic}>OpenAI compatible</span>
        <span data-on={anthropic}>Anthropic compatible</span>
      </div>
      <span className="g-label">Endpoint URL</span>
      <span className="g-input">{anthropic ? 'https://models.example.com' : 'https://models.example.com/v1'}</span>
      <span className="g-label">Upstream model ID</span>
      <span className="g-input">team-coder-large</span>
      <div className="v-model-actions">
        <span className="g-btn g-btn-outline">
          {step === 2 ? <><span className="g-spinner" />Testing</> : 'Test connection'}
        </span>
        <span className="g-btn g-btn-primary">Save model</span>
      </div>
      <p className="v-model-result" data-hidden={step !== 3}>
        <SuccessCheck state={checkState(step === 3, live)} size={12} />
        Connection works. The model answered the test request.
      </p>
    </div>
  );
}

const mcpConfig = `{
  "mcpServers": {
    "meridian": {
      "command": "meridian",
      "args": ["mcp"]
    }
  }
}`;
const mcpTools = [
  'meridian_project_create',
  'meridian_thread_create',
  'meridian_thread_list',
  'meridian_thread_read',
  'meridian_message_send',
  'meridian_run_interrupt',
  'meridian_queue_edit',
  'meridian_queue_resume',
];
const mcpSteps = mcpTools.map(() => 900);

export function McpShot({ live }: ShotProps) {
  const active = useSequence(mcpSteps, live, -1);
  return (
    <div className="v-mcp">
      <CodeBlock lang="mcp.json" code={mcpConfig} />
      <ul className="v-mcp-tools" aria-label="MCP tools">
        {mcpTools.map((tool, index) => <li key={tool} data-active={index === active}>{tool}</li>)}
      </ul>
    </div>
  );
}

const accessModes = [
  { icon: 'shield-check', label: 'Ask first', hint: 'Review approval requests' },
  { icon: 'pencil', label: 'Accept edits', hint: 'Allow edits without approval' },
  { icon: 'shield', label: 'Auto', hint: 'Use the agent\'s Auto policy' },
  { icon: 'lightning', label: 'Full access', hint: 'Skip Meridian approval prompts' },
] as const satisfies readonly { icon: IconName; label: string; hint: string }[];
const accessSteps = [1700, 1700, 1700, 1700] as const;

export function AccessShot({ live }: ShotProps) {
  const index = useSequence(accessSteps, live, 2);
  const mode = accessModes[index];
  return (
    <div className="v-access">
      <div className="g-panel g-menu" style={{ '--menu-row': index } as CSSProperties}>
        <span className="g-menu-glide" />
        {accessModes.map((option, row) => (
          <div key={option.label} className="g-menu-row" data-on={row === index}>
            <Icon name={option.icon} size={14} />
            <span className="g-menu-copy"><strong>{option.label}</strong><span>{option.hint}</span></span>
            <Icon name="check" size={12} className="g-menu-check" />
          </div>
        ))}
      </div>
      <span className="g-pick g-pick-trigger">
        <Icon name={mode.icon} size={12} />
        <span key={mode.label} className="swap-in">{mode.label}</span>
        <Icon name="caret-down" size={9} />
      </span>
    </div>
  );
}

const planItems = ['Read the workspace manifest', 'Summarize each crate in one line', 'Point at the run command'];
const planSteps = [1600, 1600, 1600, 2600] as const;

export function PlanShot({ live }: ShotProps) {
  const done = useSequence(planSteps, live, 1);
  return (
    <div className="g-panel v-plan">
      <div className="v-plan-head">
        <Icon name="list-checks" size={14} />
        <strong>Plan</strong>
        <span className="v-plan-count"><RollingDigits value={String(done)} /> of {planItems.length}</span>
      </div>
      <ol className="v-plan-list">
        {planItems.map((item, index) => (
          <li key={item} data-state={index < done ? 'done' : index === done ? 'active' : 'todo'}>
            <span className="v-plan-mark">
              <svg viewBox="0 0 10.1668 10.1668" aria-hidden="true"><path d="M1 5.52L3.92 9.17L9.17 1" /></svg>
            </span>
            {index === done && live ? <Shimmer>{item}</Shimmer> : <span>{item}</span>}
          </li>
        ))}
      </ol>
      <div className="g-status">
        <ProviderIcon src={providerIcons.codex} size={13} />
        <span>Codex</span>
        {done === 3 ? <span className="g-ok-text">Plan complete</span> : <Elapsed live={live} from={8} />}
      </div>
    </div>
  );
}
