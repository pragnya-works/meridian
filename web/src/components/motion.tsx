import { useEffect, useRef, useState, useSyncExternalStore, type CSSProperties, type RefObject } from 'react';
import { cn } from '@/lib/utils';

const reducedQuery = '(prefers-reduced-motion: reduce)';

export function prefersReducedMotion() {
  return typeof window !== 'undefined' && window.matchMedia(reducedQuery).matches;
}

function subscribeReducedMotion(notify: () => void) {
  const query = window.matchMedia(reducedQuery);
  query.addEventListener('change', notify);
  return () => query.removeEventListener('change', notify);
}

export function useReducedMotion() {
  return useSyncExternalStore(subscribeReducedMotion, prefersReducedMotion, () => false);
}

export function useInView(ref: RefObject<Element | null>, rootMargin = '0px') {
  const [inView, setInView] = useState(false);
  useEffect(() => {
    const element = ref.current;
    if (!element) return;
    const observer = new IntersectionObserver(([entry]) => setInView(entry.isIntersecting), { rootMargin });
    observer.observe(element);
    return () => observer.disconnect();
  }, [ref, rootMargin]);
  return inView;
}

/** True while the element is on screen and the visitor allows motion. */
export function useLive(ref: RefObject<Element | null>) {
  const inView = useInView(ref, '-8% 0px');
  const reduced = useReducedMotion();
  return inView && !reduced;
}

/**
 * Steps through a looping storyboard while `live`. Each entry is how long that
 * step holds. Outside the loop the storyboard rests on `rest`, which is also
 * what the prerendered page shows.
 */
export function useSequence(durations: readonly number[], live: boolean, rest = durations.length - 1) {
  const [step, setStep] = useState(rest);
  useEffect(() => {
    if (!live || prefersReducedMotion()) {
      setStep(rest);
      return;
    }
    let index = 0;
    let timer = 0;
    setStep(0);
    const advance = () => {
      timer = window.setTimeout(() => {
        index = (index + 1) % durations.length;
        setStep(index);
        advance();
      }, durations[index]);
    };
    advance();
    return () => window.clearTimeout(timer);
  }, [live, rest, durations]);
  return step;
}

/** Whole-second timer in the desktop app's "14s" format. */
export function Elapsed({ live, from, className }: { live: boolean; from: number; className?: string }) {
  const [seconds, setSeconds] = useState(from);
  useEffect(() => {
    setSeconds(from);
    if (!live) return;
    const started = performance.now() - from * 1000;
    const timer = window.setInterval(() => setSeconds(Math.floor((performance.now() - started) / 1000)), 1000);
    return () => window.clearInterval(timer);
  }, [live, from]);
  const label = seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
  return <span className={cn('elapsed', className)}>{label}</span>;
}

export function Shimmer({ children, className }: { children: string; className?: string }) {
  return <span className={cn('t-shimmer', className)} data-text={children}>{children}</span>;
}

const thinkHold = 2000;
const thinkSwap = 150;
const thinkGap = 50;

type ThinkLine = { id: number; text: string; phase: 'live' | 'enter' | 'exit' };

/** A status line that shimmers while a state holds, then swaps to the next one. */
export function ThinkingStates({ states, live, className }: { states: readonly string[]; live: boolean; className?: string }) {
  const [lines, setLines] = useState<ThinkLine[]>([{ id: 0, text: states[0], phase: 'live' }]);
  const longest = states.reduce((widest, state) => (state.length > widest.length ? state : widest));

  useEffect(() => {
    setLines([{ id: 0, text: states[0], phase: 'live' }]);
    if (!live) return;
    let index = 0;
    let id = 0;
    const cycle = () => {
      index = (index + 1) % states.length;
      const next: ThinkLine = { id: ++id, text: states[index], phase: 'enter' };
      setLines((current) => [...current.map((line) => ({ ...line, phase: 'exit' as const })), next]);
      timer = window.setTimeout(() => {
        setLines((current) => current.map((line) => (line.id === next.id ? { ...line, phase: 'live' } : line)));
        timer = window.setTimeout(() => {
          setLines((current) => current.filter((line) => line.phase !== 'exit'));
          timer = window.setTimeout(cycle, thinkHold);
        }, thinkSwap);
      }, thinkGap);
    };
    let timer = window.setTimeout(cycle, thinkHold);
    return () => window.clearTimeout(timer);
  }, [live, states]);

  return (
    <span className={cn('t-think', className)}>
      <span className="t-think-sizer" aria-hidden="true">{longest}</span>
      {lines.map((line) => (
        <span
          key={line.id}
          className={cn('t-think-text', line.phase === 'exit' && 'is-exit', line.phase === 'enter' && 'is-enter-start', !live && 'is-still')}
          data-text={line.text}
          aria-hidden={line.phase === 'exit' ? true : undefined}
        >
          {line.text}
        </span>
      ))}
    </span>
  );
}

/** `still` shows the finished check without replaying the entrance. */
export function SuccessCheck({ state, size = 14, className }: { state: 'in' | 'out' | 'still'; size?: number; className?: string }) {
  return (
    <span className={cn('t-success-check', className)} data-state={state} aria-hidden="true">
      <svg width={size} height={size} viewBox="0 0 24 24" fill="none">
        <path d="M5 12.5 9.5 17 19 7.5" stroke="currentColor" strokeWidth="2.6" strokeLinecap="round" strokeLinejoin="round" pathLength="20" />
      </svg>
    </span>
  );
}

/*
 * Pixel-grid loader adapted from Beautiful UI's Loading State
 * (https://beautifului.dev, MIT License, Copyright (c) Shane Levine).
 * A chevron wavefront drives right; the cycle is shorter than the sweep.
 */
const chevronDelays = Array.from({ length: 9 }, (_, index) => {
  const row = Math.floor(index / 3);
  const column = index % 3;
  return (column + Math.abs(row - 1)) * 90;
});

export function LoaderGrid({ live, className }: { live: boolean; className?: string }) {
  return (
    <span className={cn('pixel-grid', className)} data-live={live} aria-hidden="true">
      {chevronDelays.map((delay, index) => (
        <i key={index} style={{ '--pixel-delay': `${delay}ms` } as CSSProperties} />
      ))}
    </span>
  );
}

/*
 * Odometer digits adapted from Beautiful UI's Approval Card
 * (https://beautifului.dev, MIT License, Copyright (c) Shane Levine).
 * Each character that changes rolls up, or down when the number falls.
 */
export function RollingDigits({ value }: { value: string }) {
  const previous = useRef(value);
  const [roll, setRoll] = useState<{ from: string; to: string; down: boolean; shifted: boolean } | null>(null);

  useEffect(() => {
    if (previous.current === value) return;
    const from = previous.current;
    previous.current = value;
    if (prefersReducedMotion()) {
      setRoll(null);
      return;
    }
    setRoll({ from, to: value, down: Number(value) < Number(from), shifted: false });
    let second = 0;
    const first = requestAnimationFrame(() => {
      second = requestAnimationFrame(() => setRoll((current) => current && { ...current, shifted: true }));
    });
    const done = window.setTimeout(() => setRoll(null), 400);
    return () => {
      cancelAnimationFrame(first);
      cancelAnimationFrame(second);
      window.clearTimeout(done);
    };
  }, [value]);

  if (!roll) return <span className="rolling">{value}</span>;
  return (
    <span className="rolling">
      {Array.from(roll.to, (next, index) => {
        const old = roll.from[index] ?? '';
        if (old === next) return <span key={index}>{next}</span>;
        const [top, bottom] = roll.down ? [next, old] : [old, next];
        const offset = roll.down ? (roll.shifted ? '0' : '-1em') : (roll.shifted ? '-1em' : '0');
        return (
          <span key={index} className="rolling-slot">
            <span className="rolling-reel" style={{ transform: `translateY(${offset})` }}>
              <span>{top}</span>
              <span>{bottom}</span>
            </span>
          </span>
        );
      })}
    </span>
  );
}

/** Pointer cursor used in the storyboards. */
export function FakeCursor({ className }: { className?: string }) {
  return (
    <svg className={cn('fake-cursor', className)} width="18" height="20" viewBox="0 0 18 20" aria-hidden="true">
      <path d="M2 1.5v14.2l3.9-3.4 2.5 5.9 2.6-1.1-2.5-5.8h5.2z" fill="#fff" stroke="#111" strokeWidth="1.3" strokeLinejoin="round" />
    </svg>
  );
}
