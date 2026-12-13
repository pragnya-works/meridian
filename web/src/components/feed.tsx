import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { BorderBeam } from 'border-beam';
import { cn } from '@/lib/utils';
import { useColorScheme } from '../color-scheme';
import { Icon, type IconName } from './icons';
import { prefersReducedMotion, useLive, useReducedMotion } from './motion';
import {
  AccessShot,
  ApprovalShot,
  DiffShot,
  LiveRunShot,
  McpShot,
  ModelShot,
  PlanShot,
  QuestionShot,
  QueueShot,
  WorktreeShot,
  type ShotProps,
} from './shots';
import { ProviderIcon, providerIcons } from './provider-icon';
import { macosDownload, setupGuideUrl } from '../links';

const categories = [
  { id: 'highlights', label: 'Highlights' },
  { id: 'all', label: 'All demos' },
  { id: 'runs', label: 'Runs' },
  { id: 'approvals', label: 'Approvals' },
  { id: 'questions', label: 'Questions' },
  { id: 'queue', label: 'Queue' },
  { id: 'git', label: 'Git' },
  { id: 'models', label: 'Models' },
  { id: 'mcp', label: 'MCP' },
] as const;

type Category = (typeof categories)[number]['id'];
type FeatureCategory = Exclude<Category, 'all' | 'highlights'>;
export type DemoSelection = { id: string; filter: Category };

const featureIcons: Record<FeatureCategory, IconName> = {
  runs: 'lightning',
  approvals: 'shield-check',
  questions: 'question',
  queue: 'stack-plus',
  git: 'git-branch',
  models: 'sliders-horizontal',
  mcp: 'terminal',
};

type Shot = {
  id: string;
  category: FeatureCategory;
  title: string;
  summary: string;
  tone: 'dark' | 'light';
  byline: string;
  avatar: { src: string } | { icon: IconName };
  facts: [string, string][];
  interactive?: boolean;
  beam?: boolean;
  highlight?: boolean;
  Stage: (props: ShotProps) => ReactNode;
};

const shots: Shot[] = [
  {
    id: 'run',
    category: 'runs',
    title: 'Follow a run as it happens',
    summary: 'See replies, reasoning updates and tool activity as Codex reports them. In the app, expand a command to see the output it returns.',
    tone: 'dark',
    byline: 'Codex',
    avatar: { src: providerIcons.codex },
    facts: [['Agent', 'Codex'], ['Command output', 'A limited tail, when reported'], ['Thread history', 'Saved in SQLite on the workspace machine']],
    beam: true,
    Stage: LiveRunShot,
  },
  {
    id: 'question',
    category: 'questions',
    title: 'Answer when the agent asks',
    summary: 'Agents that support questions can pause for your input. Answer in the thread or skip the request.',
    tone: 'light',
    byline: 'OpenCode',
    avatar: { src: providerIcons.opencode },
    facts: [['Example agent', 'OpenCode'], ['Shown as', 'Agent question'], ['Actions', 'Send answers or Skip request']],
    Stage: QuestionShot,
  },
  {
    id: 'worktree',
    category: 'git',
    title: 'Give a thread its own checkout',
    summary: 'In a Git project, turn on Worktree to give a thread its own checkout and branch starting at committed HEAD. The toggle is available with agents that support Plan mode.',
    tone: 'light',
    byline: 'Git worktree',
    avatar: { icon: 'git-branch' },
    facts: [['Branch', 'meridian/<thread-id>'], ['Created from', 'Committed HEAD'], ['Turn it on', 'Worktree, in the composer']],
    Stage: WorktreeShot,
  },
  {
    id: 'approval',
    category: 'approvals',
    title: 'Approve commands before they run',
    summary: 'In Ask first mode, see permission requests from the agent and decide whether to allow the requested command or file change.',
    tone: 'dark',
    byline: 'Claude Code',
    avatar: { src: providerIcons.claude },
    facts: [['Access mode', 'Ask first'], ['Choices', 'Allow, Allow for session, or Decline'], ['Always allow', 'Shown when the agent offers it']],
    highlight: true,
    Stage: ApprovalShot,
  },
  {
    id: 'mcp',
    category: 'mcp',
    title: 'Use Meridian from an MCP client',
    summary: 'Run Meridian in MCP mode to create projects and threads, read threads and send messages over stdio. You can also interrupt runs and edit or resume the queue.',
    tone: 'light',
    byline: 'meridian mcp',
    avatar: { icon: 'terminal' },
    facts: [['Command', 'meridian mcp'], ['Transport', 'stdio'], ['Tools', 'Eight, including run interruption and queue editing']],
    interactive: true,
    Stage: McpShot,
  },
  {
    id: 'queue',
    category: 'queue',
    title: 'Queue the next message',
    summary: 'Queue follow-ups and edit them before they start. With Codex, press Command+Return to steer a running turn instead.',
    tone: 'light',
    byline: 'Codex',
    avatar: { src: providerIcons.codex },
    facts: [['Return', 'Adds a follow-up to the queue'], ['Command+Return', 'Steers a running Codex turn'], ['Queued messages', 'Editable until claimed by the runtime']],
    highlight: true,
    Stage: QueueShot,
  },
  {
    id: 'diff',
    category: 'git',
    title: 'Review changes after a turn',
    summary: 'Meridian snapshots the thread\'s folder before and after each turn, so every file a turn changed is listed, whichever tool changed it. Snapshots live in a separate Git repository and leave your workspace index alone.',
    tone: 'dark',
    byline: 'Git checkpoints',
    avatar: { icon: 'git-branch' },
    facts: [['Default', 'On, MERIDIAN_CHECKPOINTS=0 turns it off'], ['Stored in', 'A separate Git repository'], ['Workspace index', 'Left alone']],
    highlight: true,
    Stage: DiffShot,
  },
  {
    id: 'access',
    category: 'approvals',
    title: 'Choose how much a thread can do',
    summary: 'Pick an access mode per thread in the composer. How it applies to approvals and filesystem access depends on the agent.',
    tone: 'dark',
    byline: 'Access modes',
    avatar: { icon: 'shield-check' },
    facts: [['Modes', 'Ask first, Accept edits, Auto, Full access'], ['Scope', 'Per thread'], ['Set from', 'The composer']],
    Stage: AccessShot,
  },
  {
    id: 'plan',
    category: 'runs',
    title: 'Track the agent\'s plan',
    summary: 'When an agent shares a plan, the thread shows the steps and their progress. The Plan toggle is available with agents that support Plan mode.',
    tone: 'dark',
    byline: 'Codex',
    avatar: { src: providerIcons.codex },
    facts: [['Shown as', 'Plan, with progress'], ['Turn on Plan mode', 'In the composer for supported agents']],
    Stage: PlanShot,
  },
  {
    id: 'models',
    category: 'models',
    title: 'Use your own model endpoint',
    summary: 'With OpenCode 2.x, connect an OpenAI Chat Completions or Anthropic Messages endpoint that supports streaming and tools.',
    tone: 'dark',
    byline: 'OpenCode',
    avatar: { src: providerIcons.opencode },
    facts: [['Runs through', 'OpenCode 2.x on the host'], ['Endpoints', 'OpenAI or Anthropic compatible'], ['Needs', 'Streaming and tool calls']],
    Stage: ModelShot,
  },
];

function visibleShots(filter: Category) {
  if (filter === 'all') return shots;
  if (filter === 'highlights') return shots.filter((shot) => shot.highlight);
  return shots.filter((shot) => shot.category === filter);
}

function Avatar({ shot, size = 24 }: { shot: Shot; size?: number }) {
  return (
    <span className={cn('shot-avatar', 'icon' in shot.avatar && 'is-glyph')} style={{ width: size, height: size }}>
      {'src' in shot.avatar
        ? <ProviderIcon src={shot.avatar.src} size={Math.round(size * 0.58)} />
        : <Icon name={shot.avatar.icon} size={Math.round(size * 0.55)} />}
    </span>
  );
}

function ExpandGlyph() {
  return (
    <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M9.5 2.5h4v4M13.5 2.5 9 7M6.5 13.5h-4v-4M2.5 13.5 7 9" />
    </svg>
  );
}

function ShotCard({ shot, paused, onOpen }: { shot: Shot; paused: boolean; onOpen: (id: string) => void }) {
  const ref = useRef<HTMLElement>(null);
  const live = useLive(ref) && !paused;
  const scheme = useColorScheme();
  const { Stage } = shot;
  const media = (
    <div className="shot-media">
      <div className="shot-stage" data-live={live} aria-hidden={shot.interactive ? undefined : true}>
        <Stage live={live} />
      </div>
      <Avatar shot={shot} />
      {!shot.interactive && <span className="shot-expand" aria-hidden="true"><ExpandGlyph /></span>}
    </div>
  );
  return (
    <article
      ref={ref}
      className={cn('shot', !shot.interactive && 'is-clickable')}
      data-tone={shot.tone}
    >
      {shot.beam ? (
        <BorderBeam className="shot-beam" size="md" colorVariant="ocean" theme={scheme} active={live} strength={0.7} borderRadius={8}>
          {media}
        </BorderBeam>
      ) : media}
      <div className="shot-caption">
        <h3>
          <button type="button" className="shot-title" aria-haspopup="dialog" onClick={(event) => {
            event.currentTarget.focus({ preventScroll: true });
            onOpen(shot.id);
          }}>{shot.title}</button>
        </h3>
        <p>{shot.summary}</p>
      </div>
    </article>
  );
}

const closeMs = 150;

export function DemoDialog({ selection, onSelect }: { selection: DemoSelection | null; onSelect: (selection: DemoSelection | null) => void }) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const closeTimer = useRef<number | null>(null);
  const [phase, setPhase] = useState<'idle' | 'open' | 'closing'>('idle');
  const reduced = useReducedMotion();
  const list = visibleShots(selection?.filter ?? 'all');
  const index = list.findIndex((shot) => shot.id === selection?.id);
  const shot = index === -1 ? null : list[index];
  const hasShot = shot !== null;

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog || !hasShot || dialog.open) return;
    dialog.showModal();
    closeRef.current?.focus({ preventScroll: true });
    const frame = requestAnimationFrame(() => setPhase('open'));
    return () => cancelAnimationFrame(frame);
  }, [hasShot]);

  useEffect(() => () => {
    if (closeTimer.current !== null) window.clearTimeout(closeTimer.current);
  }, []);

  const close = useCallback(() => {
    const dialog = dialogRef.current;
    if (!dialog?.open || closeTimer.current !== null) return;
    const finish = () => {
      closeTimer.current = null;
      dialog.close();
      setPhase('idle');
      onSelect(null);
    };
    if (prefersReducedMotion()) {
      finish();
      return;
    }
    setPhase('closing');
    closeTimer.current = window.setTimeout(finish, closeMs);
  }, [onSelect]);

  const change = (id: string) => {
    if (!selection || closeTimer.current !== null) return;
    dialogRef.current?.scrollTo(0, 0);
    onSelect({ ...selection, id });
  };
  const step = (offset: number) => {
    if (index === -1 || list.length < 2) return;
    change(list[(index + offset + list.length) % list.length].id);
  };

  const others = shot ? list.filter((other) => other.id !== shot.id) : [];
  const more = others.slice(Math.max(0, index), Math.max(0, index) + 4);
  if (more.length < Math.min(4, others.length)) more.push(...others.slice(0, Math.min(4, others.length) - more.length));

  return (
    <dialog
      ref={dialogRef}
      className={cn('shot-dialog', phase === 'open' && 'is-open', phase === 'closing' && 'is-closing')}
      aria-labelledby="shot-dialog-title"
      onClick={(event) => { if (event.target === event.currentTarget) close(); }}
      onCancel={(event) => { event.preventDefault(); close(); }}
      onKeyDown={(event) => {
        if (event.key === 'ArrowRight') step(1);
        if (event.key === 'ArrowLeft') step(-1);
      }}
    >
      {shot && (
        <div className="shot-dialog-frame t-modal">
          <div className="shot-dialog-media" data-tone={shot.tone} key={shot.id}>
            <div className="shot-dialog-stage" data-live={!reduced}>
              <shot.Stage live={!reduced} />
            </div>
          </div>
          <aside className="shot-dialog-side">
            <div className="side-top">
              <h2 id="shot-dialog-title">{shot.title}</h2>
              <p>{shot.summary}</p>
            </div>
            <div className="side-author">
              <Avatar shot={shot} size={28} />
              <span><strong>{shot.byline}</strong><span>Illustrated demo</span></span>
            </div>
            <div className="side-actions">
              <a className="btn btn-primary btn-block" href={macosDownload}><Icon name="download-simple" size={14} />Get Meridian</a>
              <a className="btn btn-outline btn-block" href={setupGuideUrl}>Setup guide<Icon name="caret-right" size={11} /></a>
              <p>Universal DMG for macOS 13 or later.</p>
            </div>
            <dl className="side-facts">
              {shot.facts.map(([label, value]) => (
                <div key={label}><dt>{label}</dt><dd>{value}</dd></div>
              ))}
            </dl>
            {more.length > 0 && (
              <section className="side-more" aria-labelledby="shot-dialog-more">
                <h3 id="shot-dialog-more">More from Meridian</h3>
                <ul className="side-more-list">
                  {more.map((other) => (
                    <li key={other.id}>
                      <button type="button" className="side-more-button" onClick={() => {
                        closeRef.current?.focus({ preventScroll: true });
                        change(other.id);
                      }}>
                        <span className="side-more-icon"><Icon name={featureIcons[other.category]} size={15} /></span>
                        <span>{other.title}</span>
                        <Icon name="caret-right" size={11} className="side-more-arrow" />
                      </button>
                    </li>
                  ))}
                </ul>
              </section>
            )}
          </aside>
          <div className="shot-dialog-tools">
            {list.length > 1 && (
              <>
                <button type="button" className="round-button" aria-label="Previous card" onClick={() => step(-1)}><Icon name="caret-left" size={12} /></button>
                <button type="button" className="round-button" aria-label="Next card" onClick={() => step(1)}><Icon name="caret-right" size={12} /></button>
              </>
            )}
            <button ref={closeRef} type="button" className="round-button" aria-label="Close" onClick={close}><Icon name="x" size={12} /></button>
          </div>
        </div>
      )}
    </dialog>
  );
}

export function FeatureGallery({ onOpen, paused }: { onOpen: (selection: DemoSelection) => void; paused: boolean }) {
  const [filter, setFilter] = useState<Category>('highlights');
  // Filtered-out demos stay in the document so the HTML includes every summary.
  const shown = new Set(visibleShots(filter).map((shot) => shot.id));

  return (
    <section className="band features" id="features" aria-labelledby="features-title">
      <div className="shell">
        <div className="band-head">
          <div>
            <p className="section-kicker">The workflow</p>
            <h2 id="features-title">Stay in the loop.<br />Keep moving.</h2>
          </div>
          <p>See how approvals, queued follow-ups and Git checkpoints work in these illustrated demos.</p>
        </div>
        <div className="chips" role="group" aria-label="Filter feature demos">
          {categories.map((category) => (
            <button key={category.id} type="button" className="chip" aria-pressed={filter === category.id} onClick={() => setFilter(category.id)}>
              {category.label}
            </button>
          ))}
        </div>
        <div className="feature-grid">
          {shots.map((shot) => {
            if (!shown.has(shot.id)) {
              return (
                <article key={shot.id} className="shot" hidden>
                  <h3>{shot.title}</h3>
                  <p>{shot.summary}</p>
                </article>
              );
            }
            return <ShotCard key={`${filter}:${shot.id}`} shot={shot} paused={paused} onOpen={(id) => onOpen({ id, filter })} />;
          })}
        </div>
      </div>
    </section>
  );
}
