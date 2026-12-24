import type { CSSProperties } from 'react';
import { cn } from '@/lib/utils';
import {
  T,
  between,
  draftText,
  followUp,
  hovering,
  isDraft,
  pressing,
  queued,
  selectedThread,
} from './film-script';
import { TurnTrigger, menuAgents } from './turn-menu';
import { Icon } from './icons';
import { SuccessCheck } from './motion';
import { ComposerA, ComposerView } from './film-composer';
import { Counts, Item, LiveStatus, Reply, Tool } from './film-parts';
import { useFilm } from './film-clock';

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
          turn={<span className="turn"><TurnTrigger agent={menuAgents.opencode} /></span>}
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

export function Pane() {
  const thread = useFilm(selectedThread);
  return (
    <div className="film-panes">
      <div className="film-pane-swap" data-on={thread === 'a'}><ThreadA /></div>
      <div className="film-pane-swap" data-on={thread === 'b'}><ThreadB /></div>
    </div>
  );
}
