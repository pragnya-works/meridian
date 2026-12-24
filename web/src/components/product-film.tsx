import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  END,
  H,
  POSTER,
  W,
  cameraAt,
  chapterAt,
  chapterEnd,
  chapters,
  clamp01,
  dragging,
  easePointer,
  loopFade,
  moveIndex,
  moves,
  clicks,
  type Point,
  type Rect as ShotRect,
  type Target,
} from './film-script';
import { useLive, useReducedMotion } from './motion';
import { ClockContext, createClock } from './film-clock';
import { Cursor, Header, Rail, Sidebar } from './film-chrome';
import { Pane } from './film-threads';

const seekOut = 200;
const seekIn = 320;
const pointerEaseMs = 45;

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
    const fit = Math.min((vw - pad * 2) / W, (vh - pad * 2) / H);
    const frameFor = (shot: ShotRect) => {
      const scale = Math.min((vw - pad * 2) / shot.w, (vh - pad * 2) / shot.h, fit * (narrow ? 2.4 : 1.3));
      return {
        scale,
        x: place(vw / 2 - (shot.x + shot.w / 2) * scale, W * scale, vw, pad),
        y: place(vh / 2 - (shot.y + shot.h / 2) * scale, H * scale, vh, pad),
      };
    };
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
      let [px, py] = pointAt(t);
      const last = pointerRef.current;
      if (last && t > last.t && t - last.t < 100) {
        const follow = 1 - Math.exp(-(t - last.t) / pointerEaseMs);
        px = last.x + (px - last.x) * follow;
        py = last.y + (py - last.y) * follow;
      }
      pointerRef.current = { t, x: px, y: py };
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
