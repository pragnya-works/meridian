/**
 * The hero film's storyboard. Everything on screen is a pure function of the
 * film time `t` in milliseconds, so the film can loop, pause and jump to a
 * chapter like a video, and the prerendered page shows a real frame of it.
 *
 * Coordinates are in the window's own pixels: the app window is laid out at a
 * fixed 1040 by 585 and a camera scales it into the stage. On narrow stages the
 * thread column reflows to 488 pixels and the camera uses the `tight` shots.
 */

export const W = 1040;
export const H = 585;

export const chapters = [
  { id: 'start', title: 'Start a thread', start: 0, poster: 5300 },
  { id: 'run', title: 'Watch it work', start: 7000, poster: 13200 },
  { id: 'approve', title: 'Approve what runs', start: 14000, poster: 15800 },
  { id: 'answer', title: 'Answer its questions', start: 19500, poster: 23100 },
  { id: 'queue', title: 'Queue the next step', start: 26000, poster: 30300 },
  { id: 'review', title: 'Review the changes', start: 31500, poster: 35300 },
] as const;

export const END = 38000;
/** The frame shown before the film starts, without JavaScript and with reduced motion. */
export const POSTER = chapters[2].poster;

export function chapterAt(t: number) {
  let index = 0;
  chapters.forEach((chapter, i) => { if (t >= chapter.start) index = i; });
  return index;
}

export function chapterEnd(index: number) {
  return chapters[index + 1]?.start ?? END;
}

export const T = {
  focusDraft: 1000,
  typeDraft: 1150,
  pickerOpen: 3400,
  hoverCodex: 3800,
  pickCodex: 4100,
  worktreeOn: 4900,
  worktreeTip: [4950, 5750],
  created: 6200,
  working: 7300,
  thought: 7500,
  read: 8200,
  searched: 8800,
  edit1: 9500,
  edit2: 10100,
  replyA: 10700,
  needsInputB: 12000,
  approval: 14000,
  allowed: 16450,
  ranTests: 16700,
  testsPass: 18200,
  openB: 20550,
  hour: 22900,
  next: 23650,
  search: 24300,
  suggest: 24700,
  answered: 25500,
  openA: 27050,
  focusFollow: 27900,
  typeFollow: 28050,
  queueTip: [29850, 30700],
  queued: 30650,
  replyDone: 31500,
  changes: 32800,
  expand: 34050,
  idleA: 35600,
  claim: 36000,
} as const;

export const draftText = 'Add a request ID to every response';
export const followUp = 'Add a test for a missing header';

// ---------- Easing and interpolation ----------

export const clamp01 = (value: number) => Math.min(1, Math.max(0, value));
export const easeInOut = (p: number) => (p < 0.5 ? 4 * p * p * p : 1 - (-2 * p + 2) ** 3 / 2);
/** A hand on a trackpad: a soft start, a quick middle and a long settle. */
export const easePointer = (p: number) => 1 - (1 - p ** 1.35) ** 3;

/** A deterministic pseudo-random sequence, so typing jitter is the same on every loop. */
function jitter(seed: number) {
  let state = seed;
  return () => {
    state = (state * 1664525 + 1013904223) % 4294967296;
    return state / 4294967296;
  };
}

/** Per-character times for human-looking typing. */
function typing(text: string, start: number, pace: number, seed: number) {
  const random = jitter(seed);
  let at = start;
  return Array.from(text, (char, index) => {
    const previous = text[index - 1];
    at += pace * (0.55 + random() * 0.9) + (previous === ' ' ? pace * 0.6 : 0);
    return char === ' ' ? at - pace * 0.3 : at;
  });
}

const draftKeys = typing(draftText, T.typeDraft, 42, 7);
const followKeys = typing(followUp, T.typeFollow, 36, 11);

const countBefore = (times: readonly number[], t: number) => {
  let count = 0;
  while (count < times.length && times[count] <= t) count += 1;
  return count;
};

/** Words of a streamed reply that have arrived by `t`. */
export function streamed(text: string, start: number, t: number, pace = 70) {
  if (t < start) return '';
  const words = text.split(' ');
  const count = Math.min(words.length, Math.floor((t - start) / pace) + 1);
  return words.slice(0, count).join(' ');
}

export const between = (t: number, from: number, to: number) => t >= from && t < to;

// ---------- Thread state ----------

export type ThreadId = 'a' | 'b';
export type ThreadStatus = 'working' | 'approval' | 'input' | 'idle';

export function selectedThread(t: number): ThreadId {
  return between(t, T.openB, T.openA) ? 'b' : 'a';
}

export const isDraft = (t: number) => t < T.created;

export function threadStatus(id: ThreadId | 'c', t: number): ThreadStatus | 'absent' {
  if (id === 'c') return 'idle';
  if (id === 'b') return between(t, T.needsInputB, T.answered) ? 'input' : 'working';
  if (t < T.created) return 'absent';
  if (between(t, T.approval, T.allowed)) return 'approval';
  if (between(t, T.idleA, T.claim)) return 'idle';
  return 'working';
}

export type Status = { tone: 'live' | 'warn' | 'quiet'; label: string; since: number } | null;

export function statusLine(id: ThreadId, t: number): Status {
  if (id === 'b') {
    return t < T.answered
      ? { tone: 'quiet', label: 'Waiting for your answer', since: T.needsInputB - 6000 }
      : { tone: 'live', label: 'Working', since: T.needsInputB - 6000 };
  }
  if (t < T.created) return null;
  if (t < T.working) return { tone: 'live', label: 'Starting agent', since: T.created };
  if (between(t, T.approval, T.allowed)) return { tone: 'warn', label: 'Waiting for your approval', since: T.created };
  if (between(t, T.idleA, T.claim)) return null;
  return { tone: 'live', label: 'Working', since: t >= T.claim ? T.claim : T.created };
}

export function elapsedLabel(since: number, t: number) {
  const seconds = Math.max(0, Math.floor((t - since) / 1000));
  return seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
}

// ---------- Composer state ----------

export function draftTyped(t: number) {
  return draftText.slice(0, countBefore(draftKeys, t));
}

export function followTyped(t: number) {
  if (t >= T.queued) return '';
  return followUp.slice(0, countBefore(followKeys, t));
}

export const typingNow = (t: number) =>
  between(t, T.typeDraft, draftKeys.at(-1)! + 120) || between(t, T.typeFollow, followKeys.at(-1)! + 120);

export const queued = (t: number) => between(t, T.queued, T.claim);

// ---------- Cursor ----------

export type Point = readonly [number, number];
export type Target =
  | 'composer'
  | 'provider'
  | 'pick-codex'
  | 'worktree'
  | 'send'
  | 'allow'
  | 'thread-a'
  | 'thread-b'
  | 'q-hour'
  | 'q-next'
  | 'q-search'
  | 'q-suggest'
  | 'file-middleware';

type Move = { at: number; dur: number; to: Target | Point };

const offstage: Point = [W + 80, H + 40];
const aside: Point = [W - 70, 250];

export const moves: Move[] = [
  { at: 0, dur: 0, to: offstage },
  { at: 250, dur: 700, to: 'composer' },
  { at: 2850, dur: 450, to: 'provider' },
  { at: 3500, dur: 420, to: 'pick-codex' },
  { at: 4350, dur: 450, to: 'worktree' },
  { at: 5600, dur: 450, to: 'send' },
  { at: 6500, dur: 900, to: aside },
  { at: 15100, dur: 800, to: 'allow' },
  { at: 17000, dur: 700, to: aside },
  { at: 19700, dur: 750, to: 'thread-b' },
  { at: 22250, dur: 550, to: 'q-hour' },
  { at: 23150, dur: 400, to: 'q-next' },
  { at: 23900, dur: 350, to: 'q-search' },
  { at: 24400, dur: 280, to: 'q-suggest' },
  { at: 24900, dur: 400, to: 'q-next' },
  { at: 26100, dur: 750, to: 'thread-a' },
  { at: 27250, dur: 550, to: 'composer' },
  { at: 29350, dur: 400, to: 'send' },
  { at: 31000, dur: 800, to: aside },
  { at: 33300, dur: 600, to: 'file-middleware' },
  { at: 35000, dur: 900, to: offstage },
];

export const clicks = [1000, 3350, 4100, 4850, 6100, 16300, 20500, 22900, 23600, 24300, 24700, 25400, 27000, 27900, 30600, 34000];

export function moveIndex(t: number) {
  let index = 0;
  for (let i = 0; i < moves.length; i += 1) if (moves[i].at <= t) index = i;
  return index;
}

/** True once the pointer has settled on `target`, until it heads somewhere else. */
export function hovering(t: number, target: Target) {
  const move = moves[moveIndex(t)];
  return move.to === target && t >= move.at + move.dur * 0.75;
}

/** True for the moment a click on `target` is held down. */
export function pressing(t: number, target: Target) {
  return hovering(t, target) && clicks.some((at) => t >= at - 30 && t < at + 130);
}

// ---------- Camera ----------

export type Rect = { x: number; y: number; w: number; h: number };
type Shot = { at: number; dur: number; wide: Rect; tight?: Rect };

const full: Rect = { x: 0, y: 0, w: W, h: H };
const main: Rect = { x: 232, y: 0, w: W - 232, h: H };

export const shots: Shot[] = [
  { at: 0, dur: 0, wide: full, tight: main },
  { at: 500, dur: 1100, wide: { x: 270, y: 120, w: 740, h: 330 }, tight: { x: 376, y: 140, w: 520, h: 330 } },
  { at: 2800, dur: 700, wide: { x: 270, y: 70, w: 740, h: 380 }, tight: { x: 376, y: 70, w: 520, h: 400 } },
  { at: 4200, dur: 600, wide: { x: 270, y: 120, w: 740, h: 330 }, tight: { x: 376, y: 170, w: 520, h: 300 } },
  { at: 6150, dur: 1100, wide: full, tight: main },
  { at: 7600, dur: 1500, wide: { x: 270, y: 110, w: 720, h: 420 }, tight: { x: 376, y: 140, w: 520, h: 400 } },
  { at: 14000, dur: 900, wide: { x: 300, y: 170, w: 660, h: 360 }, tight: { x: 376, y: 190, w: 520, h: 340 } },
  { at: 18300, dur: 1000, wide: full, tight: { x: 0, y: 60, w: 620, h: 460 } },
  { at: 20900, dur: 1000, wide: { x: 290, y: 130, w: 700, h: 400 }, tight: { x: 376, y: 150, w: 520, h: 380 } },
  { at: 25700, dur: 900, wide: full, tight: { x: 0, y: 60, w: 620, h: 460 } },
  { at: 27200, dur: 900, wide: { x: 270, y: 230, w: 740, h: 355 }, tight: { x: 376, y: 220, w: 520, h: 365 } },
  { at: 31100, dur: 1100, wide: { x: 270, y: 120, w: 740, h: 420 }, tight: { x: 376, y: 140, w: 520, h: 400 } },
  { at: 35800, dur: 1200, wide: full, tight: main },
];

const lerp = (from: number, to: number, p: number) => from + (to - from) * p;

/** Interpolates centers linearly and sizes geometrically, so zooms feel even. */
export function cameraAt(t: number, narrow: boolean): Rect {
  let index = 0;
  for (let i = 0; i < shots.length; i += 1) if (shots[i].at <= t) index = i;
  const pick = (shot: Shot) => (narrow && shot.tight) || shot.wide;
  const to = pick(shots[index]);
  const from = pick(shots[Math.max(0, index - 1)]);
  const shot = shots[index];
  const p = shot.dur ? easeInOut(clamp01((t - shot.at) / shot.dur)) : 1;
  const w = from.w * (to.w / from.w) ** p;
  const h = from.h * (to.h / from.h) ** p;
  const cx = lerp(from.x + from.w / 2, to.x + to.w / 2, p);
  const cy = lerp(from.y + from.h / 2, to.y + to.h / 2, p);
  return { x: cx - w / 2, y: cy - h / 2, w, h };
}

/** Fades in after a loop or a fresh start, and out just before the loop. */
export function loopFade(t: number) {
  if (t < 320) return 1 - t / 320;
  if (t > END - 260) return (t - (END - 260)) / 260;
  return 0;
}
