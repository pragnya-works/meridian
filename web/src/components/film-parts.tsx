import type { ReactNode } from 'react';
import { cn } from '@/lib/utils';
import { elapsedLabel, statusLine, streamed, type ThreadId } from './film-script';
import { Icon, type IconName } from './icons';
import { LoaderGrid } from './motion';
import { useAppear, useFilm } from './film-clock';

function Rich({ text }: { text: string }) {
  return <>{text.split('`').map((part, index) => (index % 2 ? <code key={index}>{part}</code> : part))}</>;
}

export function Item({ at, until = Infinity, className, children }: { at: number; until?: number; className?: string; children: ReactNode }) {
  const state = useAppear(at);
  const gone = useFilm((t) => t >= until);
  if (!state || gone) return null;
  return (
    <div className={cn('film-item', state === 2 && 'is-entering', className)}>
      <div className="film-item-inner">{children}</div>
    </div>
  );
}

export function Tool({ icon, verb, chip, children }: { icon: IconName; verb: string; chip: string; children?: ReactNode }) {
  return (
    <div className="film-tool">
      <Icon name={icon} size={14} className="film-tool-icon" />
      <span className="film-tool-verb">{verb}</span>
      {chip && <code className="film-chip">{chip}</code>}
      {children}
    </div>
  );
}

export function Counts({ add, del }: { add: number; del: number }) {
  return (
    <span className="film-counts">
      <span className="film-add">+{add}</span>
      <span className="film-del">-{del}</span>
    </span>
  );
}

export function StatusDot({ status }: { status: string }) {
  if (status === 'idle' || status === 'absent') return <span className="film-dot-slot" />;
  return <span className="film-dot-slot">{status === 'working' ? <i className="film-row-spinner" /> : <i className="film-dot" data-status={status} />}</span>;
}

export function Reply({ text, at }: { text: string; at: number }) {
  const shown = useFilm((t) => streamed(text, at, t));
  const streaming = shown.length < text.length;
  return <p className="film-reply" data-streaming={streaming || undefined}><Rich text={shown} /></p>;
}

export function LiveStatus({ thread }: { thread: ThreadId }) {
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
