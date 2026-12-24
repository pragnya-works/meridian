import type { RefObject } from 'react';
import { cn } from '@/lib/utils';
import { BrandMark } from './brand';
import {
  T,
  between,
  chapterAt,
  chapterEnd,
  chapters,
  draftText,
  hovering,
  isDraft,
  selectedThread,
  threadStatus,
} from './film-script';
import { Icon } from './icons';
import { ProviderIcon, providerIcons } from './provider-icon';
import { StatusDot } from './film-parts';
import { useFilm } from './film-clock';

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

export function Sidebar() {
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

export function Header() {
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

export const Cursor = ({ cursorRef }: { cursorRef: RefObject<HTMLDivElement | null> }) => (
  <div ref={cursorRef} className="film-cursor">
    <svg width="22" height="24" viewBox="0 0 18 20" aria-hidden="true">
      <path d="M2 1.5v14.2l3.9-3.4 2.5 5.9 2.6-1.1-2.5-5.8h5.2z" fill="#fff" stroke="#111214" strokeWidth="1.2" strokeLinejoin="round" />
    </svg>
  </div>
);

export function Rail({ railRef, playing, canPlay, onToggle, onSeek }: {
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
