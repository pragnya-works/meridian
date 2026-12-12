import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type CSSProperties,
  type ReactNode,
  type RefObject,
} from 'react';
import { cn } from '@/lib/utils';
import { BrandMark } from './brand';
import {
  END,
  H,
  POSTER,
  T,
  W,
  between,
  cameraAt,
  chapterAt,
  chapterEnd,
  chapters,
  clamp01,
  draftText,
  dragging,
  draftTyped,
  easePointer,
  effortLight,
  effortPosition,
  elapsedLabel,
  followTyped,
  followUp,
  hovering,
  isDraft,
  loopFade,
  moveIndex,
  moves,
  pressing,
  queued,
  selectedThread,
  statusLine,
  streamed,
  threadStatus,
  typingNow,
  clicks,
  efforts,
  type Point,
  type Rect as ShotRect,
  type Target,
  type ThreadId,
} from './film-script';
import { EffortBrain, EffortPopover } from './film-effort';
import { Icon, type IconName } from './icons';
import { LoaderGrid, SuccessCheck, useLive, useReducedMotion } from './motion';
import { ProviderIcon, providerIcons } from './provider-icon';

// ---------- Clock ----------

type Clock = { get: () => number; set: (t: number) => void; subscribe: (listener: () => void) => () => void };

function createClock(initial: number): Clock {
  let time = initial;
  const listeners = new Set<() => void>();
  return {
    get: () => time,
    set(next) {
      time = next;
      listeners.forEach((listener) => listener());
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
  };
}

const ClockContext = createContext<Clock>(createClock(POSTER));

/** Re-renders only when the selected value changes, not on every frame. */
function useFilm<V extends string | number | boolean | null>(select: (t: number) => V): V {
  const clock = useContext(ClockContext);
  return useSyncExternalStore(clock.subscribe, () => select(clock.get()), () => select(POSTER));
}

/** 0 before `at`, 2 just after it (entering), 1 once settled. */
function useAppear(at: number) {
  return useFilm((t) => (t < at ? 0 : t - at < 480 ? 2 : 1));
}

// ---------- Small parts ----------

const agentsInPicker = [
  { id: 'claude', name: 'Claude Code', icon: providerIcons.claude, model: 'Sonnet 5.5' },
  { id: 'codex', name: 'Codex', icon: providerIcons.codex, model: 'GPT-5.5' },
  { id: 'opencode', name: 'OpenCode', icon: providerIcons.opencode, model: 'Default model' },
  { id: 'gemini', name: 'Gemini CLI', icon: providerIcons.gemini },
  { id: 'droid', name: 'Factory Droid', icon: providerIcons.droid },
] as const;

function Rich({ text }: { text: string }) {
  return <>{text.split('`').map((part, index) => (index % 2 ? <code key={index}>{part}</code> : part))}</>;
}

function Item({ at, until = Infinity, className, children }: { at: number; until?: number; className?: string; children: ReactNode }) {
  const state = useAppear(at);
  const gone = useFilm((t) => t >= until);
  if (!state || gone) return null;
  return (
    <div className={cn('film-item', state === 2 && 'is-entering', className)}>
      <div className="film-item-inner">{children}</div>
    </div>
  );
}

function Tool({ icon, verb, chip, children }: { icon: IconName; verb: string; chip: string; children?: ReactNode }) {
  return (
    <div className="film-tool">
      <Icon name={icon} size={14} className="film-tool-icon" />
      <span className="film-tool-verb">{verb}</span>
      {chip && <code className="film-chip">{chip}</code>}
      {children}
    </div>
  );
}

function Counts({ add, del }: { add: number; del: number }) {
  return (
    <span className="film-counts">
      <span className="film-add">+{add}</span>
      <span className="film-del">-{del}</span>
    </span>
  );
}

function StatusDot({ status }: { status: string }) {
  if (status === 'idle' || status === 'absent') return <span className="film-dot-slot" />;
  return <span className="film-dot-slot">{status === 'working' ? <i className="film-row-spinner" /> : <i className="film-dot" data-status={status} />}</span>;
}

function Reply({ text, at }: { text: string; at: number }) {
  const shown = useFilm((t) => streamed(text, at, t));
  const streaming = shown.length < text.length;
  return <p className="film-reply" data-streaming={streaming || undefined}><Rich text={shown} /></p>;
}

function LiveStatus({ thread }: { thread: ThreadId }) {
  const key = useFilm((t) => {
    const status = statusLine(thread, t);
    return status ? `${status.tone}|${status.label}|${elapsedLabel(status.since, t)}` : null;
  });
  if (!key) return null;
  const [tone, label, elapsed] = key.split('|');
  return (
    <div className="film-status" data-tone={tone}>
      {tone === 'live' ? <LoaderGrid live /> : <i className="film-status-dot" />}
      <span key={label} className="film-status-label" data-text={label}>{label}</span>
      <span className="film-elapsed">{elapsed}</span>
    </div>
  );
}

// ---------- Sidebar ----------

function ThreadRow({ id, title, time, icon }: { id: 'a' | 'b' | 'c'; title: string; time: string; icon: string }) {
  const status = useFilm((t) => threadStatus(id, t));
  const selected = useFilm((t) => !isDraft(t) && selectedThread(t) === id);
  const hover = useFilm((t) => (id === 'c' ? false : hovering(t, `thread-${id}`)));
  const entering = useFilm((t) => id === 'a' && between(t, T.created, T.created + 480));
  if (status === 'absent') return null;
  return (
    <li
      className={cn('film-thread', entering && 'is-entering')}
      data-selected={selected}
      data-hover={hover}
      data-film-target={id === 'c' ? undefined : `thread-${id}`}
    >
      <StatusDot status={status} />
      <span className="film-thread-title">{title}</span>
      <ProviderIcon src={icon} size={12} className="film-thread-agent" />
      <span className="film-thread-time">{time}</span>
    </li>
  );
}

function Sidebar() {
  const draft = useFilm(isDraft);
  return (
    <div className="film-sidebar">
      <div className="film-lights"><i /><i /><i /></div>
      <div className="film-brand"><BrandMark size={18} />Meridian</div>
      <div className="film-new" data-on={draft}><Icon name="pencil" size={14} />New thread</div>
      <div className="film-caption"><span>Projects</span><Icon name="plus" size={12} /></div>
      <div className="film-project">
        <Icon name="caret-down" size={10} className="film-faint" />
        <Icon name="folder-simple" size={14} className="film-muted" />
        <span>fieldnotes-api</span>
        <span className="film-mono film-faint">{draft ? 2 : 3}</span>
      </div>
      <ul className="film-threads">
        <ThreadRow id="a" title={draftText} time="now" icon={providerIcons.codex} />
        <ThreadRow id="b" title="Review cache strategy" time="4m" icon={providerIcons.opencode} />
        <ThreadRow id="c" title="Update release notes" time="2h" icon={providerIcons.gemini} />
      </ul>
      <div className="film-footer">
        <span><Icon name="sliders-horizontal" size={14} />Custom models</span>
        <span><Icon name="gear-six" size={14} />Settings</span>
      </div>
    </div>
  );
}

// ---------- Header ----------

function Header() {
  const view = useFilm((t) => (isDraft(t) ? 'draft' : selectedThread(t)));
  const thread = view === 'b'
    ? { title: 'Review cache strategy', icon: providerIcons.opencode }
    : { title: draftText, icon: providerIcons.codex };
  return (
    <div className="film-header">
      {view !== 'draft' && (
        <div key={view} className="film-header-title">
          <strong>{thread.title}</strong>
          <span className="film-header-actions">
            <ProviderIcon src={thread.icon} size={13} className="film-faint" />
            <Icon name="file-text" size={15} />
            <Icon name="terminal" size={15} />
            <Icon name="dots-three" size={16} />
          </span>
        </div>
      )}
    </div>
  );
}

// ---------- Composer ----------

type ComposerProps = {
  text: string;
  hint: string;
  focused: boolean;
  caret: boolean;
  agent: { name: string; icon: string; model: string };
  effort?: ReactNode;
  access: { icon: IconName; label: string };
  worktree?: boolean;
  busy: boolean;
  steer: boolean;
  sendPressed: boolean;
  sendHover: boolean;
  providerHover?: boolean;
  providerPressed?: boolean;
  worktreeHover?: boolean;
  worktreePressed?: boolean;
  tooltip?: 'worktree' | 'queue' | null;
  picker?: { open: boolean; hover: number; selected: number };
  branch: string;
};

function Tooltip({ children }: { children: string }) {
  return <span className="film-tooltip">{children}</span>;
}

function ComposerView(props: ComposerProps) {
  const ready = props.text.length > 0;
  return (
    <div className="film-dock-inner">
      <div className="film-composer" data-focused={props.focused}>
        <div className="film-composer-text">
          {props.text && <span>{props.text}</span>}
          {props.focused && <i className="film-caret" data-blink={!props.caret} />}
          {!props.text && <span className="film-hint">{props.hint}</span>}
        </div>
        <div className="film-toolbar">
          <span className="film-tool-button"><Icon name="paperclip" size={14} /></span>
          <span className="film-pick film-agent" data-film-target="provider" data-hover={props.providerHover || props.picker?.open} data-pressed={props.providerPressed}>
            <ProviderIcon key={props.agent.name} src={props.agent.icon} size={14} />
            <Icon name="caret-down" size={9} className="film-faint" />
            {props.picker?.open && (
              <span className="film-popover" style={{ '--row': props.picker.hover } as CSSProperties}>
                <span className="film-popover-caption">Agents found on this machine</span>
                <span className="film-popover-glide" />
                {agentsInPicker.map((agent, index) => (
                  <span
                    key={agent.id}
                    className="film-popover-row"
                    data-on={index === props.picker!.hover}
                    data-film-target={agent.id === 'codex' ? 'pick-codex' : undefined}
                  >
                    <ProviderIcon src={agent.icon} size={13} />
                    <span>{agent.name}</span>
                    {index === props.picker!.selected && <Icon name="check" size={11} className="film-popover-check" />}
                  </span>
                ))}
              </span>
            )}
          </span>
          <span key={props.agent.model} className="film-pick film-swap">
            <span>{props.agent.model}</span>
            <Icon name="caret-down" size={9} className="film-faint" />
          </span>
          {props.effort}
          <span className="film-toolbar-end">
            {props.busy && <span className="film-round film-stop"><i /></span>}
            {props.steer && <span className="film-round film-steer" data-ready={ready}><Icon name="lightning" size={13} /></span>}
            <span
              className="film-round film-send"
              data-ready={ready}
              data-pressed={props.sendPressed}
              data-hover={props.sendHover}
              data-film-target="send"
            >
              <Icon name={props.busy ? 'stack-plus' : 'arrow-up'} size={14} />
              {props.tooltip === 'queue' && <Tooltip>Queue for the next turn (Enter)</Tooltip>}
            </span>
          </span>
        </div>
      </div>
      <div className="film-tray">
        <span className="film-pick">
          <Icon name={props.access.icon} size={13} />
          <span>{props.access.label}</span>
          <Icon name="caret-down" size={9} className="film-faint" />
        </span>
        <span className="film-pick"><Icon name="list-checks" size={13} /><span>Plan</span></span>
        {props.worktree !== undefined && (
          <span className="film-pick film-toggle" data-on={props.worktree} data-hover={props.worktreeHover} data-pressed={props.worktreePressed} data-film-target="worktree">
            <Icon name="git-branch" size={13} />
            <span>Worktree</span>
            {props.tooltip === 'worktree' && <Tooltip>Run in an isolated Git worktree</Tooltip>}
          </span>
        )}
        <span className="film-path">
          <Icon name="folder-simple" size={11} />
          <code>~/code/fieldnotes-api</code>
          <Icon name="git-branch" size={11} />
          <code key={props.branch} className="film-swap">{props.branch}</code>
        </span>
      </div>
    </div>
  );
}

/** The reasoning control: a brain that fills, and the slider it opens. */
function Effort() {
  const open = useFilm((t) => between(t, T.effortOpen, T.effortClose));
  const position = useFilm((t) => Math.round(effortPosition(t) * 1000) / 1000);
  const explicit = useFilm((t) => t >= T.effortDrag);
  const held = useFilm(dragging);
  const glow = useFilm((t) => (between(t, T.effortOpen, T.effortClose) ? Math.round(effortLight(t).glow * 100) / 100 : 0));
  const age = useFilm((t) => (between(t, T.effortOpen, T.effortClose) ? Math.round(effortLight(t).age * 1000) / 1000 : 0));
  const hover = useFilm((t) => hovering(t, 'effort'));
  const press = useFilm((t) => pressing(t, 'effort'));
  const level = Math.round(position);
  return (
    <span className="film-pick film-effort-pick" data-film-target="effort" data-hover={hover || open} data-pressed={press} data-top={explicit && level >= 2} data-default={!explicit}>
      <EffortBrain position={position} />
      <span key={level} className="film-swap">{efforts[level].name}</span>
      <Icon name="caret-down" size={9} className="film-faint" />
      {open && <EffortPopover position={position} explicit={explicit} glow={glow} age={age} held={held} />}
    </span>
  );
}

function ComposerA() {
  const draft = useFilm(isDraft);
  const text = useFilm((t) => (isDraft(t) ? draftTyped(t) : followTyped(t)));
  const focused = useFilm((t) => between(t, T.focusDraft, T.created) || between(t, T.focusFollow, T.queued + 400));
  const caret = useFilm(typingNow);
  const codex = useFilm((t) => t >= T.pickCodex);
  const worktree = useFilm((t) => t >= T.worktreeOn);
  const picker = useFilm((t) => (between(t, T.pickerOpen, T.pickCodex) ? (t >= T.hoverCodex ? 1 : 0) : -1));
  const tooltip = useFilm((t) => (between(t, ...T.worktreeTip) ? 'worktree' : between(t, ...T.queueTip) ? 'queue' : null));
  const busy = useFilm((t) => !isDraft(t) && threadStatus('a', t) !== 'idle');
  const sendPressed = useFilm((t) => pressing(t, 'send'));
  const sendHover = useFilm((t) => hovering(t, 'send'));
  const providerHover = useFilm((t) => hovering(t, 'provider'));
  const providerPressed = useFilm((t) => pressing(t, 'provider'));
  const worktreePressed = useFilm((t) => pressing(t, 'worktree'));
  const worktreeHover = useFilm((t) => hovering(t, 'worktree'));
  const agent = codex ? agentsInPicker[1] : agentsInPicker[0];
  return (
    <ComposerView
      text={text}
      hint={draft ? `Ask ${agent.name} to build, fix, or explain` : 'Send a follow-up'}
      focused={focused}
      caret={caret}
      agent={agent}
      effort={codex ? <Effort /> : null}
      access={{ icon: 'pencil', label: 'Accept edits' }}
      worktree={worktree}
      busy={busy}
      steer={busy}
      sendPressed={sendPressed}
      sendHover={sendHover}
      providerHover={providerHover}
      providerPressed={providerPressed}
      worktreeHover={worktreeHover}
      worktreePressed={worktreePressed}
      tooltip={tooltip}
      picker={{ open: picker >= 0, hover: Math.max(0, picker), selected: 0 }}
      branch={worktree ? 'meridian/thr_7f3a' : 'main'}
    />
  );
}

// ---------- Thread A: the Codex run ----------

const replyA = 'Added a `request_id` middleware in `src/middleware.rs`. It keeps an incoming `x-request-id` or generates one, then sets it on every response. Running the tests next.';
const replyDone = 'Every response now carries an `x-request-id` header, and all 42 tests pass.';

function Approval() {
  const decided = useFilm((t) => t >= T.allowed);
  const press = useFilm((t) => pressing(t, 'allow'));
  const hover = useFilm((t) => hovering(t, 'allow'));
  if (decided) {
    return (
      <div className="film-decided">
        <Icon name="check" size={13} />
        <span>Allowed</span>
        <code className="film-chip">cargo test --workspace</code>
      </div>
    );
  }
  return (
    <div className="film-card film-approval">
      <div className="film-card-head">
        <Icon name="shield-check" size={14} className="film-warn" />
        <strong>Approval needed</strong>
        <span className="film-pill">Command</span>
      </div>
      <code className="film-command"><span className="film-faint">$</span> cargo test --workspace</code>
      <div className="film-actions">
        <span className="film-btn film-btn-primary" data-film-target="allow" data-pressed={press} data-hover={hover}><Icon name="check" size={11} />Allow</span>
        <span className="film-btn film-btn-outline">Allow for session</span>
        <span className="film-btn film-btn-ghost">Always allow</span>
        <span className="film-btn film-btn-danger">Decline</span>
      </div>
    </div>
  );
}

function TestRun() {
  const passed = useFilm((t) => t >= T.testsPass);
  const fresh = useFilm((t) => between(t, T.testsPass, T.testsPass + 600));
  return (
    <Tool icon="terminal" verb={passed ? 'Ran' : 'Running'} chip="cargo test --workspace">
      {passed
        ? <span className="film-pass"><SuccessCheck state={fresh ? 'in' : 'still'} size={11} />42 passed</span>
        : <span className="film-spinner" />}
    </Tool>
  );
}

const hunk = [
  [3, ' ', 'use axum::{extract::Request, middleware::Next};'],
  [4, '+', 'use uuid::Uuid;'],
  [5, '+', ''],
  [6, '+', 'pub const REQUEST_ID: &str = "x-request-id";'],
  [7, '+', ''],
  [4, '-', 'pub async fn log(req: Request, next: Next) -> Response {'],
  [8, '+', 'pub async fn request_id(req: Request, next: Next) -> Response {'],
] as const;

function Changes() {
  const open = useFilm((t) => t >= T.expand);
  const hover = useFilm((t) => hovering(t, 'file-middleware'));
  return (
    <div className="film-card film-changes">
      <div className="film-card-head">
        <Icon name="pencil" size={13} className="film-faint" />
        <strong>2 files changed</strong>
        <Counts add={22} del={2} />
        <Icon name="caret-down" size={10} className="film-faint film-push" />
      </div>
      <div className="film-file" data-hover={hover} data-open={open} data-film-target="file-middleware">
        <Icon name="caret-right" size={9} className="film-file-caret" />
        <code>src/middleware.rs</code>
        <Counts add={18} del={2} />
      </div>
      <div className="film-hunk" data-open={open}>
        <div className="film-hunk-inner">
          {hunk.map(([line, mark, code], index) => (
            <span key={index} className="film-hunk-line" data-mark={mark} style={{ '--i': index } as CSSProperties}>
              <span className="film-hunk-no">{line}</span>
              <span className="film-hunk-mark">{mark}</span>
              <span>{code}</span>
            </span>
          ))}
        </div>
      </div>
      <div className="film-file">
        <Icon name="caret-right" size={9} className="film-file-caret" />
        <code>src/server.rs</code>
        <Counts add={4} del={0} />
      </div>
    </div>
  );
}

function Hello() {
  return (
    <div className="film-hello">
      <strong>What should we build?</strong>
      <span><Icon name="folder-simple" size={13} />fieldnotes-api<code>~/code/fieldnotes-api</code></span>
    </div>
  );
}

function QueueRow() {
  const shown = useFilm(queued);
  const fresh = useFilm((t) => between(t, T.queued, T.queued + 480));
  if (!shown) return null;
  return (
    <div className={cn('film-queue', fresh && 'is-entering')}>
      <Icon name="stack-plus" size={13} className="film-faint" />
      <span>{followUp}</span>
      <span className="film-queue-tools">
        <Icon name="lightning" size={12} />
        <Icon name="pencil" size={12} />
        <Icon name="x" size={12} />
      </span>
    </div>
  );
}

function ThreadA() {
  const draft = useFilm(isDraft);
  return (
    <div className="film-pane" data-draft={draft}>
      <Hello />
      <div className="film-timeline">
        <div className="film-column">
          <Item at={T.created}><p className="film-bubble">{draftText}</p></Item>
          <Item at={T.thought}><Tool icon="brain" verb="Thought for 3s" chip="" /></Item>
          <Item at={T.read}><Tool icon="file-text" verb="Read" chip="src/server.rs" /></Item>
          <Item at={T.searched}><Tool icon="magnifying-glass" verb="Searched" chip="request_id" /></Item>
          <Item at={T.edit1}><Tool icon="pencil" verb="Edited" chip="src/middleware.rs"><Counts add={18} del={2} /></Tool></Item>
          <Item at={T.edit2}><Tool icon="pencil" verb="Edited" chip="src/server.rs"><Counts add={4} del={0} /></Tool></Item>
          <Item at={T.replyA}><Reply text={replyA} at={T.replyA} /></Item>
          <Item at={T.approval}><Approval /></Item>
          <Item at={T.ranTests}><TestRun /></Item>
          <Item at={T.replyDone}><Reply text={replyDone} at={T.replyDone} /></Item>
          <Item at={T.changes}><Changes /></Item>
          <Item at={T.claim}><p className="film-bubble">{followUp}</p></Item>
          <LiveStatus thread="a" />
        </div>
      </div>
      <div className="film-dock">
        <QueueRow />
        <ComposerA />
      </div>
    </div>
  );
}

// ---------- Thread B: an OpenCode question ----------

const lifetimes = ['Five minutes', 'One hour', 'Until the index changes'];
const routes = ['/search', '/suggest', '/related'];

function Question() {
  const step = useFilm((t) => (t >= T.answered ? 3 : t >= T.next ? 2 : t >= T.hour ? 1 : 0));
  const checks = useFilm((t) => `${t >= T.search ? 1 : 0}${t >= T.suggest ? 1 : 0}0`);
  const press = useFilm((t) => pressing(t, 'q-next'));
  const hover = useFilm((t) => hovering(t, 'q-next'));
  const hoverHour = useFilm((t) => hovering(t, 'q-hour'));
  if (step === 3) {
    return (
      <div className="film-decided">
        <Icon name="check" size={13} />
        <span>Answers sent</span>
      </div>
    );
  }
  const second = step === 2;
  return (
    <div className="film-card film-question">
      <div className="film-card-head">
        <Icon name="question" size={14} className="film-accent" />
        <strong className="film-accent">Agent question</strong>
        <span className="film-push film-mono film-faint">{second ? 2 : 1} of 2</span>
      </div>
      <div className="film-q-viewport">
        <div className="film-q-track" data-second={second}>
          <div className="film-q-page">
            <p className="film-q-title">How long should cached results live?</p>
            <p className="film-q-hint">Select one</p>
            <ul className="film-q-options">
              {lifetimes.map((option, index) => (
                <li
                  key={option}
                  data-on={index === 1 && step >= 1}
                  data-hover={index === 1 && hoverHour}
                  data-film-target={index === 1 ? 'q-hour' : undefined}
                >
                  <span className="film-radio" />{option}
                </li>
              ))}
            </ul>
          </div>
          <div className="film-q-page">
            <p className="film-q-title">Which routes should use it?</p>
            <p className="film-q-hint">Select any that apply</p>
            <ul className="film-q-options">
              {routes.map((route, index) => (
                <li key={route} data-on={checks[index] === '1'} data-film-target={index === 0 ? 'q-search' : index === 1 ? 'q-suggest' : undefined}>
                  <span className="film-check">
                    <svg viewBox="0 0 10.1668 10.1668" aria-hidden="true"><path d="M1 5.52L3.92 9.17L9.17 1" /></svg>
                  </span>
                  <code>{route}</code>
                </li>
              ))}
            </ul>
          </div>
        </div>
      </div>
      <div className="film-q-foot">
        <span className="film-btn film-btn-ghost">Skip request</span>
        <span className="film-btn film-btn-primary" data-film-target="q-next" data-pressed={press} data-hover={hover}>
          <span key={second ? 'send' : 'next'} className="film-swap">{second ? 'Send answers' : 'Next'}</span>
        </span>
      </div>
    </div>
  );
}

function ThreadB() {
  return (
    <div className="film-pane">
      <div className="film-timeline">
        <div className="film-column">
          <p className="film-bubble">Cache search results so repeat queries skip the index</p>
          <Tool icon="brain" verb="Thought for 6s" chip="" />
          <Tool icon="file-text" verb="Read" chip="src/search/mod.rs" />
          <Tool icon="magnifying-glass" verb="Searched" chip="cache" />
          <Question />
          <LiveStatus thread="b" />
        </div>
      </div>
      <div className="film-dock">
        <ComposerView
          text=""
          hint="Send a follow-up"
          focused={false}
          caret={false}
          agent={agentsInPicker[2]}
          access={{ icon: 'shield-check', label: 'Ask first' }}
          busy
          steer={false}
          sendPressed={false}
          sendHover={false}
          branch="main"
        />
      </div>
    </div>
  );
}

// Both threads stay mounted: building one from nothing on every switch costs
// a long frame on a slow machine.
function Pane() {
  const thread = useFilm(selectedThread);
  return (
    <div className="film-panes">
      <div className="film-pane-swap" data-on={thread === 'a'}><ThreadA /></div>
      <div className="film-pane-swap" data-on={thread === 'b'}><ThreadB /></div>
    </div>
  );
}

// ---------- Cursor ----------

const Cursor = ({ cursorRef }: { cursorRef: RefObject<HTMLDivElement | null> }) => (
  <div ref={cursorRef} className="film-cursor">
    <svg width="22" height="24" viewBox="0 0 18 20" aria-hidden="true">
      <path d="M2 1.5v14.2l3.9-3.4 2.5 5.9 2.6-1.1-2.5-5.8h5.2z" fill="#fff" stroke="#111214" strokeWidth="1.2" strokeLinejoin="round" />
    </svg>
  </div>
);

// ---------- Chapter rail ----------

function Rail({ railRef, playing, canPlay, onToggle, onSeek }: {
  railRef: RefObject<HTMLDivElement | null>;
  playing: boolean;
  canPlay: boolean;
  onToggle: () => void;
  onSeek: (index: number) => void;
}) {
  const current = useFilm(chapterAt);
  return (
    <div ref={railRef} className="film-rail" data-chapter={current}>
      {canPlay && (
        <button type="button" className="film-play" aria-label={playing ? 'Pause demo' : 'Play demo'} onClick={onToggle}>
          <svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true">
            {playing
              ? <path d="M3.5 2.5v7M8.5 2.5v7" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
              : <path d="M3.5 2.2v7.6a.6.6 0 0 0 .9.5l6-3.8a.6.6 0 0 0 0-1L4.4 1.7a.6.6 0 0 0-.9.5z" fill="currentColor" />}
          </svg>
        </button>
      )}
      <p className="film-now" aria-hidden="true">
        <span className="film-mono">0{current + 1}</span>
        <span key={current} className="film-swap">{chapters[current].title}</span>
      </p>
      <ol className="film-chapters" aria-label="Demo chapters">
        {chapters.map((chapter, index) => (
          <li key={chapter.id} style={{ flexGrow: chapterEnd(index) - chapter.start }}>
            <button
              type="button"
              aria-label={chapter.title}
              aria-current={index === current ? 'step' : undefined}
              data-state={index < current ? 'done' : index === current ? 'now' : 'next'}
              onClick={() => onSeek(index)}
            >
              <span className="film-chapter-label">{chapter.title}</span>
              <span className="film-track"><i /></span>
            </button>
          </li>
        ))}
      </ol>
    </div>
  );
}

// ---------- Film ----------

const seekOut = 200;
const seekIn = 320;
/** How quickly the pointer closes on a target that the page moves under it. */
const pointerEaseMs = 45;

/**
 * Centres the window while it fits. Once a push-in makes it wider than the
 * view, the margin shrinks to zero so the frame crops into the window rather
 * than showing a sliver of backdrop beside it.
 */
function place(offset: number, size: number, view: number, pad: number) {
  if (size + pad * 2 <= view) return (view - size) / 2;
  const margin = Math.min(pad, Math.max(0, pad - (size + pad * 2 - view) / 2));
  return Math.min(margin, Math.max(view - size - margin, offset));
}

export function ProductFilm({ paused }: { paused: boolean }) {
  const clock = useMemo(() => createClock(POSTER), []);
  const stageRef = useRef<HTMLDivElement>(null);
  const viewRef = useRef<HTMLDivElement>(null);
  const worldRef = useRef<HTMLDivElement>(null);
  const cursorRef = useRef<HTMLDivElement>(null);
  const pointerRef = useRef<{ t: number; x: number; y: number } | null>(null);
  const railRef = useRef<HTMLDivElement>(null);
  const seekRef = useRef<{ to: number; start: number; applied: boolean } | null>(null);
  const started = useRef(false);
  const targets = useRef(new Map<Target, Point>());
  const visible = useLive(stageRef);
  const reduced = useReducedMotion();
  const [playing, setPlaying] = useState(true);
  const running = visible && playing && !paused;

  const resolve = useCallback((to: Target | Point, scale: number, origin: DOMRect): Point => {
    if (typeof to !== 'string') return to;
    const element = worldRef.current?.querySelector(`[data-film-target="${to}"]`);
    if (element) {
      const rect = element.getBoundingClientRect();
      const point: Point = [(rect.left + rect.width * 0.55 - origin.left) / scale, (rect.top + rect.height * 0.6 - origin.top) / scale];
      targets.current.set(to, point);
      return point;
    }
    return targets.current.get(to) ?? [W - 70, 250];
  }, []);

  const paint = useCallback((t: number, now = performance.now()) => {
    const view = viewRef.current;
    const world = worldRef.current;
    if (!view || !world) return;
    const vw = view.clientWidth;
    const vh = view.clientHeight;
    if (!vw || !vh) return;
    const narrow = vw < 600;
    const pad = narrow ? 10 : 26;
    // Push in on the action, but never so far that the window stops reading as a window.
    const fit = Math.min((vw - pad * 2) / W, (vh - pad * 2) / H);
    const frameFor = (shot: ShotRect) => {
      const scale = Math.min((vw - pad * 2) / shot.w, (vh - pad * 2) / shot.h, fit * (narrow ? 2.4 : 1.3));
      return {
        scale,
        x: place(vw / 2 - (shot.x + shot.w / 2) * scale, W * scale, vw, pad),
        y: place(vh / 2 - (shot.y + shot.h / 2) * scale, H * scale, vh, pad),
      };
    };
    // Easing between two framings that already respect the edges keeps every
    // frame inside them. Clamping the frame in flight instead stops the camera
    // dead the moment it reaches an edge.
    const camera = cameraAt(t, narrow);
    const from = frameFor(camera.from);
    const to = frameFor(camera.to);
    const scale = from.scale + (to.scale - from.scale) * camera.p;
    const x = from.x + (to.x - from.x) * camera.p;
    const y = from.y + (to.y - from.y) * camera.p;
    world.style.transform = `translate(${x}px, ${y}px) scale(${scale})`;
    world.toggleAttribute('data-narrow', narrow);

    let fade = started.current ? loopFade(t) : 0;
    const seek = seekRef.current;
    if (seek) {
      const elapsed = now - seek.start;
      if (elapsed < seekOut) fade = Math.max(fade, elapsed / seekOut);
      else if (elapsed < seekOut + seekIn) fade = Math.max(fade, 1 - (elapsed - seekOut) / seekIn);
      else seekRef.current = null;
    }
    world.style.opacity = fade ? String(1 - fade) : '';

    const cursor = cursorRef.current;
    if (cursor && started.current) {
      const origin = world.getBoundingClientRect();
      const pointAt = (time: number): Point => {
        const index = moveIndex(time);
        const move = moves[index];
        const to = resolve(move.to, scale, origin);
        const from = index ? resolve(moves[index - 1].to, scale, origin) : to;
        const p = move.dur ? easePointer(clamp01((time - move.at) / move.dur)) : 1;
        const dx = to[0] - from[0];
        const dy = to[1] - from[1];
        const bow = Math.sin(Math.PI * p) * 0.08;
        return [from[0] + dx * p - dy * bow, from[1] + dy * p + dx * bow];
      };
      // Targets move as the page under them does; close on them smoothly.
      let [px, py] = pointAt(t);
      const last = pointerRef.current;
      if (last && t > last.t && t - last.t < 100) {
        const follow = 1 - Math.exp(-(t - last.t) / pointerEaseMs);
        px = last.x + (px - last.x) * follow;
        py = last.y + (py - last.y) * follow;
      }
      pointerRef.current = { t, x: px, y: py };
      // Like the system pointer, it hides while it rests or while someone types.
      const move = moves[moveIndex(t)];
      const next = moves[moveIndex(t) + 1];
      const resting = t - (move.at + move.dur);
      const waiting = next ? next.at - t : Infinity;
      const shown = Math.max(clamp01((1500 - resting) / 350), clamp01((700 - waiting) / 300));
      cursor.style.opacity = String(shown);
      const down = dragging(t) || clicks.some((at) => t >= at - 30 && t < at + 110);
      cursor.style.transform = `translate(${px - 2.5}px, ${py - 2}px) scale(${down ? 0.84 : 1})`;
    }

    const rail = railRef.current;
    if (rail) {
      const index = chapterAt(t);
      const start = chapters[index].start;
      rail.style.setProperty('--film-progress', String(clamp01((t - start) / (chapterEnd(index) - start))));
    }
  }, [resolve]);

  useLayoutEffect(() => {
    paint(clock.get());
    const view = viewRef.current;
    if (!view) return;
    const observer = new ResizeObserver(() => paint(clock.get()));
    observer.observe(view);
    return () => observer.disconnect();
  }, [clock, paint]);

  useEffect(() => {
    if (!running) return;
    if (!started.current) {
      started.current = true;
      stageRef.current?.setAttribute('data-started', '');
      clock.set(0);
      // Paint the opening frame in this task, so no frame draws it under the poster's camera.
      paint(0);
    }
    let frame = 0;
    let last = performance.now();
    const tick = (now: number) => {
      let t = clock.get() + Math.min(64, now - last);
      last = now;
      const seek = seekRef.current;
      if (seek && !seek.applied && now - seek.start >= seekOut) {
        seek.applied = true;
        t = seek.to;
      }
      if (t >= END) t -= END;
      clock.set(t);
      paint(t, now);
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [running, clock, paint]);

  const onSeek = useCallback((index: number) => {
    if (running) {
      seekRef.current = { to: chapters[index].start, start: performance.now(), applied: false };
      return;
    }
    const t = chapters[index].poster;
    clock.set(t);
    requestAnimationFrame(() => paint(t));
  }, [running, clock, paint]);

  return (
    <ClockContext.Provider value={clock}>
      <figure className="product-showcase" id="product-preview" aria-label="Meridian workspace demo">
        <div ref={stageRef} className="product-stage film-stage" data-live={running}>
          <div ref={viewRef} className="film-view">
            <div ref={worldRef} className="film-world" aria-hidden="true">
              <div className="film-window">
                <Sidebar />
                <div className="film-main">
                  <Header />
                  <Pane />
                </div>
              </div>
              <Cursor cursorRef={cursorRef} />
            </div>
          </div>
          <Rail
            railRef={railRef}
            playing={playing}
            canPlay={!reduced}
            onToggle={() => setPlaying((value) => !value)}
            onSeek={onSeek}
          />
        </div>
      </figure>
    </ClockContext.Provider>
  );
}
