import { useLayoutEffect, useRef, type CSSProperties } from 'react';
import { efforts } from './film-script';
import { Icon } from './icons';

// The desktop app's effort control (`effort.rs` and `effort_field.rs` in
// meridian-ui), drawn for the film. Everything here follows from its props, so
// pausing or seeking the film holds it exactly.

/** The brain beside the level's name, filled from the bottom as it rises. */
export function EffortBrain({ position }: { position: number }) {
  const filled = 0.4 + 0.6 * (position / (efforts.length - 1));
  // The drawing stops short of its box, so measure the fill on the drawing.
  const top = filled >= 1 ? 0 : 90 - 80 * filled;
  return (
    <span className="film-brain">
      <Icon name="brain" size={13} />
      <Icon name="brain" size={13} style={{ clipPath: `inset(${top}% 0 0 0)` }} />
    </span>
  );
}

const trackWidth = 272;
const trackHeight = 28;
const thumbSize = 22;
const inset = trackHeight / 2;
/** Canvas pixels per point: sharp under the film camera's push-in. */
const density = 3;

export const thumbCentre = (position: number) => inset + (trackWidth - inset * 2) * (position / (efforts.length - 1));

/** A stable value in [0, 1) for one cell, so each keeps its own rhythm. */
function noise(column: number, row: number, salt: number) {
  let x = (Math.imul(column, 0x9e3779b9) + Math.imul(row, 0x85ebca6b) + Math.imul(salt, 0xc2b2ae35)) >>> 0;
  x = (x ^ (x >>> 15)) >>> 0;
  x = Math.imul(x, 0x2c1b3c6d) >>> 0;
  x = (x ^ (x >>> 13)) >>> 0;
  return (x >>> 8) / 2 ** 24;
}

const pitch = 4.5;
const cell = 3;
const rows = 6;
const sweep = 0.7;
const scatter = 0.25;
const rise = 0.18;
const accent = [141, 147, 245];
const strong = [180, 184, 250];
const ink = [242, 242, 244];
const mix = (a: number[], b: number[], p: number) => a.map((value, index) => Math.round(value + (b[index] - value) * p));

/** The pixel field: cells catch outward from the thumb, then twinkle. */
function paintField(context: CanvasRenderingContext2D, head: number, glow: number, age: number) {
  const span = head * (0.45 + 0.55 * glow);
  if (span <= 0 || glow <= 0) return;
  const top = trackHeight / 2 - (rows * pitch - (pitch - cell)) / 2;
  for (let column = 0; column < Math.ceil(span / pitch); column += 1) {
    const x = head - (column + 1) * pitch;
    const distance = Math.min(1, (column * pitch) / span);
    for (let row = 0; row < rows; row += 1) {
      const since = age - distance * sweep - noise(column, row, 1) * scatter;
      const lit = Math.min(1, Math.max(0, since / rise));
      if (x < 0 || !lit || noise(column, row, 2) > 1.15 - distance) continue;
      const speed = 1.5 + noise(column, row, 3) * 3.5;
      const twinkle = 0.5 + 0.5 * Math.sin(age * speed + noise(column, row, 4) * Math.PI * 2);
      const flare = Math.max(0, 1 - Math.abs(since - rise) / rise) * 0.5;
      const alpha = Math.min(1, glow * lit * (1 - distance) ** 0.7 * (0.55 + 0.45 * twinkle + flare));
      const base = mix(accent, strong, noise(column, row, 5) ** 3);
      const [r, g, b] = mix(base, ink, Math.max(0, 1 - distance * 6) * 0.7);
      context.fillStyle = `rgba(${r}, ${g}, ${b}, ${alpha})`;
      context.fillRect(x, top + row * pitch, cell, cell);
    }
  }
}

type PopoverProps = { position: number; explicit: boolean; glow: number; age: number; held: boolean };

export function EffortPopover({ position, explicit, glow, age, held }: PopoverProps) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const level = Math.round(position);
  const centre = thumbCentre(position);

  useLayoutEffect(() => {
    const context = canvas.current?.getContext('2d');
    if (!context) return;
    context.setTransform(density, 0, 0, density, 0, 0);
    context.clearRect(0, 0, trackWidth, trackHeight);
    paintField(context, centre, glow, age);
  }, [centre, glow, age]);

  return (
    <span className="film-effort" data-hot={glow > 0}>
      <span className="film-effort-head">
        <span>Effort</span>
        <span key={level} className="film-effort-level film-swap">{efforts[level].name}</span>
        <span className="film-effort-default" data-on={!explicit}>Model default</span>
      </span>
      <span className="film-effort-ends"><span>Faster</span><span>Deeper</span></span>
      <span className="film-effort-track">
        <span className="film-effort-fill" style={{ width: centre + thumbSize / 2 + 3 }} />
        <canvas ref={canvas} width={trackWidth * density} height={trackHeight * density} />
        {efforts.map((effort, index) => (
          <i key={effort.name} style={{ left: thumbCentre(index), '--fade': thumbCentre(index) < centre ? 1 - glow : 1 } as CSSProperties} />
        ))}
        <span className="film-effort-thumb" data-held={held} data-film-target="effort-thumb" style={{ transform: `translateX(${centre - thumbSize / 2}px)` }} />
      </span>
      <span className="film-effort-detail">{efforts[level].detail}</span>
    </span>
  );
}
