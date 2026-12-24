import type { ReactNode } from 'react';
import {
  T,
  between,
  dragging,
  draftTyped,
  effortLight,
  effortPosition,
  followTyped,
  hovering,
  isDraft,
  pressing,
  threadStatus,
  typingNow,
  efforts,
} from './film-script';
import { EffortBrain, EffortPopover } from './film-effort';
import { TurnMenu, TurnTrigger, menuAgents } from './turn-menu';
import { Icon, type IconName } from './icons';
import { useFilm } from './film-clock';

type ComposerProps = {
  text: string;
  hint: string;
  focused: boolean;
  caret: boolean;
  turn: ReactNode;
  access: { icon: IconName; label: string };
  worktree?: boolean;
  busy: boolean;
  steer: boolean;
  sendPressed: boolean;
  sendHover: boolean;
  worktreeHover?: boolean;
  worktreePressed?: boolean;
  tooltip?: 'worktree' | 'queue' | null;
  branch: string;
};

function Tooltip({ children }: { children: string }) {
  return <span className="film-tooltip">{children}</span>;
}

export function ComposerView(props: ComposerProps) {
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
          {props.turn}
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

function Turn() {
  const open = useFilm((t) => between(t, T.pickerOpen, T.worktreeOn));
  const codex = useFilm((t) => t >= T.pickCodex);
  const side = useFilm((t) => (between(t, T.agentOpen, T.effortOpen) ? 'agent' : between(t, T.effortOpen, T.worktreeOn) ? 'effort' : null));
  const position = useFilm((t) => Math.round(effortPosition(t) * 1000) / 1000);
  const explicit = useFilm((t) => t >= T.effortDrag);
  const held = useFilm(dragging);
  const glow = useFilm((t) => (between(t, T.effortOpen, T.worktreeOn) ? Math.round(effortLight(t).glow * 100) / 100 : 0));
  const age = useFilm((t) => (between(t, T.effortOpen, T.worktreeOn) ? Math.round(effortLight(t).age * 1000) / 1000 : 0));
  const hover = useFilm((t) => hovering(t, 'picker'));
  const press = useFilm((t) => pressing(t, 'picker'));
  const pointed = useFilm((t) => (hovering(t, 'agent-row') ? 'agent' : hovering(t, 'pick-codex') ? 'codex' : hovering(t, 'effort') ? 'effort' : null));
  const agent = codex ? menuAgents.codex : menuAgents.claude;
  const level = Math.round(position);
  const effort = codex ? efforts[level].name : null;
  return (
    <span className="turn">
      <TurnTrigger
        agent={agent}
        effort={effort ? { name: effort, top: explicit && level >= 2 } : undefined}
        open={open}
        hover={hover}
        pressed={press}
        target="picker"
      />
      {open && (
        <TurnMenu
          agent={agent}
          effort={effort ? { name: effort, brain: <EffortBrain position={position} /> } : undefined}
          side={side}
          hover={pointed}
          slider={<EffortPopover position={position} explicit={explicit} glow={glow} age={age} held={held} />}
        />
      )}
    </span>
  );
}

export function ComposerA() {
  const draft = useFilm(isDraft);
  const text = useFilm((t) => (isDraft(t) ? draftTyped(t) : followTyped(t)));
  const focused = useFilm((t) => between(t, T.focusDraft, T.created) || between(t, T.focusFollow, T.queued + 400));
  const caret = useFilm(typingNow);
  const codex = useFilm((t) => t >= T.pickCodex);
  const worktree = useFilm((t) => t >= T.worktreeOn);
  const tooltip = useFilm((t) => (between(t, ...T.worktreeTip) ? 'worktree' : between(t, ...T.queueTip) ? 'queue' : null));
  const busy = useFilm((t) => !isDraft(t) && threadStatus('a', t) !== 'idle');
  const sendPressed = useFilm((t) => pressing(t, 'send'));
  const sendHover = useFilm((t) => hovering(t, 'send'));
  const worktreePressed = useFilm((t) => pressing(t, 'worktree'));
  const worktreeHover = useFilm((t) => hovering(t, 'worktree'));
  const agent = codex ? menuAgents.codex : menuAgents.claude;
  return (
    <ComposerView
      text={text}
      hint={draft ? `Ask ${agent.name} to build, fix, or explain` : 'Send a follow-up'}
      focused={focused}
      caret={caret}
      turn={<Turn />}
      access={{ icon: 'pencil', label: 'Accept edits' }}
      worktree={worktree}
      busy={busy}
      steer={busy}
      sendPressed={sendPressed}
      sendHover={sendHover}
      worktreeHover={worktreeHover}
      worktreePressed={worktreePressed}
      tooltip={tooltip}
      branch={worktree ? 'meridian/thr_7f3a' : 'main'}
    />
  );
}
