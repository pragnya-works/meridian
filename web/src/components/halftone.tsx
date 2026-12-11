import { useEffect, useRef } from 'react';
import { useColorScheme, type ColorScheme } from '../color-scheme';
import { prefersReducedMotion, useLive } from './motion';

const spacing = 7;
// Seam proportions from design/brand/generate.py, as fractions of the mark's box.
const radiusRatio = 0.4504;
const riseRatio = 0.0495;
const halfGapRatio = 0.0214;
const splitDelay = 220;
const splitDuration = 1500;
const pulsePeriod = 6400;
const pulseTravel = 2600;
const shades = 12;

type Rgb = readonly [number, number, number];
const ramps: Record<ColorScheme, { paper: readonly Rgb[]; accent: readonly Rgb[] }> = {
  dark: {
    paper: [[58, 60, 68], [138, 140, 149], [228, 229, 233], [255, 255, 255]],
    accent: [[46, 49, 128], [92, 98, 208], [141, 147, 245], [218, 220, 255]],
  },
  light: {
    paper: [[198, 200, 212], [114, 116, 128], [40, 41, 50], [13, 14, 18]],
    accent: [[160, 166, 255], [118, 124, 255], [86, 90, 246], [76, 50, 236]],
  },
};

function sampleRamp(ramp: readonly Rgb[], t: number) {
  const scaled = Math.min(1, Math.max(0, t)) * (ramp.length - 1);
  const index = Math.min(ramp.length - 2, Math.floor(scaled));
  const mix = scaled - index;
  const [a, b] = [ramp[index], ramp[index + 1]];
  return `rgb(${a.map((channel, i) => Math.round(channel + (b[i] - channel) * mix)).join(', ')})`;
}

const shadesOf = (ramp: readonly Rgb[]) => Array.from({ length: shades }, (_, i) => sampleRamp(ramp, i / (shades - 1)));

const themes = {
  dark: { palettes: [shadesOf(ramps.dark.paper), shadesOf(ramps.dark.accent)], seam: 'rgba(176, 180, 250, 0.6)', seamBright: '#e4e6ff', glow: '228, 230, 255', field: 'rgba(141, 147, 245, 0.5)', halo: null },
  light: { palettes: [shadesOf(ramps.light.paper), shadesOf(ramps.light.accent)], seam: 'rgba(91, 96, 230, 0.6)', seamBright: '#5b60e6', glow: '120, 126, 252', field: 'rgba(91, 96, 230, 0.5)', halo: '124, 130, 255' },
};

function clamp01(value: number) {
  return Math.min(1, Math.max(0, value));
}

/** Ease out with a small overshoot, so the halves settle like parts with weight. */
function settle(t: number) {
  const overshoot = 1.15;
  const u = t - 1;
  return 1 + (overshoot + 1) * u * u * u + overshoot * u * u;
}

/**
 * The Seam mark drawn as halftone dots. Each half is a lit hemisphere whose dot
 * size carries the shading; on arrival the disc splits along its meridian and
 * the accent half rises. A pulse of light then runs down the seam on a loop.
 * The canvas sets `data-state="settled"` once the halves reach the mark's pose.
 */
export function HalftoneMark({ className }: { className?: string }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const revealed = useRef(false);
  const live = useLive(canvasRef);
  const scheme = useColorScheme();

  useEffect(() => {
    const canvas = canvasRef.current;
    const context = canvas?.getContext('2d');
    if (!canvas || !context) return;
    const theme = themes[scheme];
    let width = 0;
    let height = 0;
    let frame = 0;
    let started = 0;
    // Until the visitor first sees it, the disc waits closed; reduced motion shows the settled mark.
    const animateSplit = !revealed.current && !prefersReducedMotion();
    const pointer = { x: -1e4, y: -1e4, inside: false };
    const lean = { x: 0, y: 0 };

    const draw = (time: number) => {
      const elapsed = started ? time - started : 0;
      const splitT = animateSplit ? (started ? clamp01((elapsed - splitDelay) / splitDuration) : 0) : 1;
      const split = settle(splitT);
      if (splitT >= 1 && canvas.dataset.state !== 'settled') {
        revealed.current = true;
        canvas.dataset.state = 'settled';
      }

      context.clearRect(0, 0, width, height);
      const box = Math.min(width * 0.82, height * 0.8);
      const radius = box * radiusRatio;
      const rise = box * riseRatio * split;
      const halfGap = box * halfGapRatio * split;
      const cx = width * 0.5;
      const cy = height * 0.5;
      if (theme.halo) {
        const halo = context.createRadialGradient(cx + radius * 0.25, cy - radius * 0.1, 0, cx + radius * 0.25, cy - radius * 0.1, radius * 1.5);
        halo.addColorStop(0, `rgba(${theme.halo}, 0.3)`);
        halo.addColorStop(0.55, `rgba(${theme.halo}, 0.1)`);
        halo.addColorStop(1, `rgba(${theme.halo}, 0)`);
        context.fillStyle = halo;
        context.fillRect(0, 0, width, height);
      }

      const drift = live ? time : 0;
      const lx = -0.48 + 0.16 * Math.sin(drift / 5200) + lean.x;
      const ly = 0.56 + 0.08 * Math.cos(drift / 6100) + lean.y;
      const lz = 0.72;
      const lightLength = Math.hypot(lx, ly, lz);
      const light = [lx / lightLength, ly / lightLength, lz / lightLength];

      // The seam pulse: a point of light travelling down the meridian, top to bottom.
      const top = cy - rise - radius;
      const bottom = cy + rise + radius;
      let pulse = 0;
      let headY = 0;
      if (live && splitT >= 1) {
        const phase = (((elapsed - splitDelay - splitDuration) % pulsePeriod) + pulsePeriod) % pulsePeriod;
        const travel = phase / pulseTravel;
        if (travel < 1) {
          const eased = 0.5 - 0.5 * Math.cos(Math.PI * travel);
          headY = top - 24 + (bottom - top + 48) * eased;
          pulse = Math.sin(Math.PI * travel) ** 0.6;
        }
      }
      const seamLight = (x: number, y: number) => {
        if (!pulse) return 0;
        const dy = y - headY;
        const along = Math.exp(-(dy * dy) / (2 * (dy < 0 ? 70 : 20) ** 2));
        return pulse * along * Math.exp(-Math.abs(x - cx) / 26);
      };
      const nearPointer = (x: number, y: number) => Math.exp(-((x - pointer.x) ** 2 + (y - pointer.y) ** 2) / (2 * 46 * 46));

      const fills = [Array.from({ length: shades }, () => new Path2D()), Array.from({ length: shades }, () => new Path2D())];
      const columns = Math.ceil(radius / spacing);
      const rows = Math.ceil(radius / spacing) + 1;
      for (const [palette, side] of [[0, -1], [1, 1]] as const) {
        const hx = cx + side * halfGap;
        const hy = cy - side * rise;
        for (let i = 0; i < columns; i += 1) {
          const x = hx + side * (spacing * 0.5 + i * spacing);
          const vx = (x - hx) / radius;
          for (let j = -rows; j < rows; j += 1) {
            const y = hy + (j + 0.5) * spacing;
            const vy = (hy - y) / radius;
            const d2 = vx * vx + vy * vy;
            if (d2 > 1) continue;
            const vz = Math.sqrt(1 - d2);
            const facing = vx * light[0] + vy * light[1] + vz * light[2];
            const lambert = Math.max(0, facing);
            const specular = Math.max(0, 2 * facing * vz - light[2]) ** 18;
            const rim = (1 - vz) ** 3;
            const glow = seamLight(x, y);
            const near = nearPointer(x, y);
            const tone = 0.2 + 0.74 * lambert + 0.22 * rim + 0.5 * glow + 0.35 * near;
            const size = Math.min(1, tone) * spacing * 0.5;
            if (size < 0.4) continue;
            const shade = clamp01(0.12 + 0.62 * lambert + 0.55 * specular + 0.16 * rim + 0.9 * glow + 0.25 * near);
            const target = fills[palette][Math.round(shade * (shades - 1))];
            target.moveTo(x + size, y);
            target.arc(x, y, size, 0, Math.PI * 2);
          }
        }
      }
      fills.forEach((buckets, palette) => buckets.forEach((path, shade) => {
        context.fillStyle = theme.palettes[palette][shade];
        context.fill(path);
      }));

      // The dotted meridian that runs through the seam.
      const seam = new Path2D();
      const seamBright = new Path2D();
      if (split > 0.6) {
        const reveal = clamp01((split - 0.6) / 0.4);
        for (let y = top - 3.5 * spacing; y < bottom + 4 * spacing; y += spacing) {
          const fade = Math.min(1, (y - top + 4 * spacing) / (4 * spacing), (bottom + 4 * spacing - y) / (4 * spacing));
          const glow = seamLight(cx, y);
          const size = 0.85 * reveal * fade + 1.5 * glow;
          if (size < 0.3) continue;
          const target = glow > 0.35 ? seamBright : seam;
          target.moveTo(cx + size, y);
          target.arc(cx, y, size, 0, Math.PI * 2);
        }
      }
      context.fillStyle = theme.seam;
      context.fill(seam);
      context.fillStyle = theme.seamBright;
      context.fill(seamBright);
      if (pulse > 0.05) {
        const glow = context.createRadialGradient(cx, headY, 0, cx, headY, 16);
        glow.addColorStop(0, `rgba(${theme.glow}, ${0.45 * pulse})`);
        glow.addColorStop(1, `rgba(${theme.glow}, 0)`);
        context.fillStyle = glow;
        context.fillRect(cx - 16, headY - 16, 32, 32);
      }

      // The quiet field around the mark: a halo at the rim, and dots that wake near the pointer.
      const field = new Path2D();
      for (let y = spacing / 2; y < height; y += spacing) {
        for (let x = spacing / 2; x < width; x += spacing) {
          if (Math.abs(x - cx) < halfGap + spacing && y > top - 5 * spacing && y < bottom + 5 * spacing) continue;
          let edge = Infinity;
          for (const side of [-1, 1]) {
            const hx = cx + side * halfGap;
            if (side * (x - hx) < 0) continue;
            edge = Math.min(edge, Math.hypot(x - hx, y - (cy - side * rise)) / radius - 1);
          }
          if (edge < 0.025) continue;
          const tone = (edge < 0.08 ? 0.2 * (1 - edge / 0.08) : 0.07) + nearPointer(x, y) * 0.25;
          const size = tone * spacing * 0.5;
          if (size < 0.4) continue;
          field.moveTo(x + size, y);
          field.arc(x, y, size, 0, Math.PI * 2);
        }
      }
      context.fillStyle = theme.field;
      context.fill(field);
    };

    const resize = () => {
      const rect = canvas.getBoundingClientRect();
      const ratio = Math.min(window.devicePixelRatio || 1, 2);
      width = rect.width;
      height = rect.height;
      canvas.width = Math.round(width * ratio);
      canvas.height = Math.round(height * ratio);
      context.setTransform(ratio, 0, 0, ratio, 0, 0);
      draw(performance.now());
    };

    const tick = (time: number) => {
      if (!started) started = time;
      const radius = Math.min(width * 0.82, height * 0.8) * radiusRatio;
      const targetX = pointer.inside ? ((pointer.x - width * 0.5) / radius) * 0.35 : 0;
      const targetY = pointer.inside ? ((height * 0.5 - pointer.y) / radius) * 0.35 : 0;
      lean.x += (targetX - lean.x) * 0.06;
      lean.y += (targetY - lean.y) * 0.06;
      draw(time);
      frame = requestAnimationFrame(tick);
    };

    const onMove = (event: PointerEvent) => {
      const rect = canvas.getBoundingClientRect();
      pointer.x = event.clientX - rect.left;
      pointer.y = event.clientY - rect.top;
      pointer.inside = true;
    };
    const onLeave = () => {
      pointer.x = -1e4;
      pointer.y = -1e4;
      pointer.inside = false;
    };

    const observer = new ResizeObserver(resize);
    observer.observe(canvas);
    resize();
    if (live) {
      canvas.addEventListener('pointermove', onMove);
      canvas.addEventListener('pointerleave', onLeave);
      frame = requestAnimationFrame(tick);
    }
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frame);
      canvas.removeEventListener('pointermove', onMove);
      canvas.removeEventListener('pointerleave', onLeave);
    };
  }, [live, scheme]);

  return <canvas ref={canvasRef} className={className} aria-hidden="true" />;
}
