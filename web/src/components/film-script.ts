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
  { id: 'start', title: 'Start a thread', start: 0, poster: 6300 },
  { id: 'run', title: 'Watch it work', start: 9300, poster: 15500 },
  { id: 'approve', title: 'Approve what runs', start: 16300, poster: 18100 },
  { id: 'answer', title: 'Answer its questions', start: 21800, poster: 25400 },
  { id: 'queue', title: 'Queue the next step', start: 28300, poster: 32600 },
  { id: 'review', title: 'Review the changes', start: 33800, poster: 37600 },
] as const;

export const END = 40300;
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
  pickerOpen: 3300,
  agentOpen: 3750,
  pickCodex: 4350,
  effortOpen: 4900,
  effortDrag: 5550,
  effortDropped: 6350,
  worktreeOn: 7200,
  worktreeTip: [7250, 8050],
  created: 8500,
  working: 9600,
  thought: 9800,
  read: 10500,
  searched: 11100,
  edit1: 11800,
  edit2: 12400,
  replyA: 13000,
  needsInputB: 14300,
  approval: 16300,
  allowed: 18750,
  ranTests: 19000,
  testsPass: 20500,
  openB: 22850,
  hour: 25200,
  next: 25950,
  search: 26600,
  suggest: 27000,
  answered: 27800,
  openA: 29350,
  focusFollow: 30200,
  typeFollow: 30350,
  queueTip: [32150, 33000],
  queued: 32950,
  replyDone: 33800,
  changes: 35100,
  expand: 36350,
  idleA: 37900,
  claim: 38300,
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

// ---------- Reasoning effort ----------

export const efforts = [
  { name: 'Low', detail: 'Fast responses with lighter reasoning' },
  { name: 'Medium', detail: 'Balances speed and reasoning depth' },
  { name: 'High', detail: 'Greater depth for complex problems' },
  { name: 'Extra high', detail: 'Extra depth for the hardest problems' },
] as const;

/** Where the thread starts: the model's own default. */
const defaultEffort = 1;
const topEffort = efforts.length - 1;

/** The thumb's place on the scale, fractional while it is dragged. */
export function effortPosition(t: number) {
  const p = clamp01((t - T.effortDrag) / (T.effortDropped - T.effortDrag));
  return defaultEffort + (topEffort - defaultEffort) * easeInOut(p);
}

/** How brightly the track is lit, and for how long it has been. */
export function effortLight(t: number) {
  // The moments the thumb comes to read the two levels that light the track.
  const half = (T.effortDropped - T.effortDrag) / 2;
  const caught = T.effortDrag + half * 0.63;
  const full = T.effortDrag + half * 1.37;
  if (t < caught) return { glow: 0, age: 0 };
  return { glow: 0.55 + 0.45 * clamp01((t - full) / 250), age: (t - caught) / 1000 };
}

// ---------- Cursor ----------

export type Point = readonly [number, number];
export type Target =
  | 'picker'
  | 'agent-row'
  | 'effort'
  | 'effort-thumb'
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
  { at: 2450, dur: 800, to: 'picker' },
  { at: 3420, dur: 380, to: 'agent-row' },
  { at: 3880, dur: 380, to: 'pick-codex' },
  { at: 4520, dur: 420, to: 'effort' },
  { at: 5100, dur: 320, to: 'effort-thumb' },
  { at: 6650, dur: 450, to: 'worktree' },
  { at: 7900, dur: 450, to: 'send' },
  { at: 8800, dur: 900, to: aside },
  { at: 17400, dur: 800, to: 'allow' },
  { at: 19300, dur: 700, to: aside },
  { at: 22000, dur: 750, to: 'thread-b' },
  { at: 24550, dur: 550, to: 'q-hour' },
  { at: 25450, dur: 400, to: 'q-next' },
  { at: 26200, dur: 350, to: 'q-search' },
  { at: 26700, dur: 280, to: 'q-suggest' },
  { at: 27200, dur: 400, to: 'q-next' },
  { at: 28400, dur: 750, to: 'thread-a' },
  { at: 31400, dur: 650, to: 'send' },
  { at: 33300, dur: 800, to: aside },
  { at: 35600, dur: 600, to: 'file-middleware' },
  { at: 37300, dur: 900, to: offstage },
];

export const clicks = [3250, 4300, 5500, 7150, 8400, 18600, 22800, 25200, 25900, 26600, 27000, 27700, 29300, 32900, 36300];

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

/** True while the thumb is held down and dragged. */
export const dragging = (t: number) => between(t, T.effortDrag - 50, T.effortDropped);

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
  { at: 500, dur: 1100, wide: { x: 270, y: 105, w: 740, h: 345 }, tight: { x: 376, y: 115, w: 520, h: 345 } },
  { at: 2800, dur: 700, wide: { x: 270, y: 70, w: 740, h: 380 }, tight: { x: 404, y: 100, w: 520, h: 360 } },
  // The other agent's models and the slider beside them need the most room.
  { at: 4200, dur: 600, wide: { x: 290, y: 24, w: 740, h: 420 }, tight: { x: 408, y: 24, w: 620, h: 420 } },
  { at: 7150, dur: 600, wide: { x: 270, y: 105, w: 740, h: 345 }, tight: { x: 376, y: 130, w: 520, h: 340 } },
  { at: 8450, dur: 1100, wide: full, tight: main },
  { at: 9900, dur: 1500, wide: { x: 270, y: 110, w: 720, h: 420 }, tight: { x: 376, y: 140, w: 520, h: 400 } },
  { at: 16300, dur: 900, wide: { x: 300, y: 170, w: 660, h: 360 }, tight: { x: 376, y: 190, w: 520, h: 340 } },
  { at: 20600, dur: 1000, wide: full, tight: { x: 0, y: 60, w: 620, h: 460 } },
  { at: 23200, dur: 1000, wide: { x: 290, y: 130, w: 700, h: 400 }, tight: { x: 376, y: 150, w: 520, h: 380 } },
  { at: 28000, dur: 900, wide: full, tight: { x: 0, y: 60, w: 620, h: 460 } },
  { at: 29500, dur: 900, wide: { x: 270, y: 230, w: 740, h: 355 }, tight: { x: 376, y: 220, w: 520, h: 365 } },
  { at: 33400, dur: 1100, wide: { x: 270, y: 120, w: 740, h: 420 }, tight: { x: 376, y: 140, w: 520, h: 400 } },
  { at: 38100, dur: 1200, wide: full, tight: main },
];

/** The two framings the camera is between at `t`, and how far along it is. */
export function cameraAt(t: number, narrow: boolean): { from: Rect; to: Rect; p: number } {
  let index = 0;
  for (let i = 0; i < shots.length; i += 1) if (shots[i].at <= t) index = i;
  const pick = (shot: Shot) => (narrow && shot.tight) || shot.wide;
  const shot = shots[index];
  return {
    from: pick(shots[Math.max(0, index - 1)]),
    to: pick(shot),
    p: shot.dur ? easeInOut(clamp01((t - shot.at) / shot.dur)) : 1,
  };
}

/** Fades in after a loop or a fresh start, and out just before the loop. */
export function loopFade(t: number) {
  if (t < 320) return 1 - t / 320;
  if (t > END - 260) return (t - (END - 260)) / 260;
  return 0;
}
