import { useEffect, useRef } from 'react';
import { useLive } from './motion';

const spacing = 7;
const tilt = 0.4;
const meridianStep = Math.PI / 6;
const parallelStep = Math.PI / 8;
const light = (() => {
  const [x, y, z] = [-0.45, 0.55, 0.7];
  const length = Math.hypot(x, y, z);
  return [x / length, y / length, z / length];
})();

function smoothstep(edge0: number, edge1: number, value: number) {
  const t = Math.min(1, Math.max(0, (value - edge0) / (edge1 - edge0)));
  return t * t * (3 - 2 * t);
}

/**
 * A rotating globe drawn as halftone dots: dot size carries the shading, and the
 * meridians read as rows of larger, brighter dots. The marker riding the equator
 * is the dot from the Meridian mark.
 */
export function HalftoneGlobe({ className }: { className?: string }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const live = useLive(canvasRef);

  useEffect(() => {
    const canvas = canvasRef.current;
    const context = canvas?.getContext('2d');
    if (!canvas || !context) return;
    let width = 0;
    let height = 0;
    let frame = 0;
    let angle = 0.85;
    let last = 0;
    const pointer = { x: -1e4, y: -1e4 };
    const cosTilt = Math.cos(tilt);
    const sinTilt = Math.sin(tilt);

    const draw = () => {
      context.clearRect(0, 0, width, height);
      const radius = Math.min(width * 0.42, height * 0.44);
      const cx = width * 0.5;
      const cy = height * 0.5;
      const lines = new Path2D();
      const body = new Path2D();
      for (let y = spacing / 2; y < height; y += spacing) {
        for (let x = spacing / 2; x < width; x += spacing) {
          const vx = (x - cx) / radius;
          const vy = (cy - y) / radius;
          const d2 = vx * vx + vy * vy;
          const near = Math.exp(-((x - pointer.x) ** 2 + (y - pointer.y) ** 2) / (2 * 46 * 46));
          let tone: number;
          let line = 0;
          if (d2 > 1) {
            const edge = Math.sqrt(d2) - 1;
            tone = (edge < 0.06 ? 0.2 * (1 - edge / 0.06) : 0.07) + near * 0.25;
          } else {
            const vz = Math.sqrt(1 - d2);
            const y1 = vy * cosTilt + vz * sinTilt;
            const z1 = vz * cosTilt - vy * sinTilt;
            const latitude = Math.asin(Math.max(-1, Math.min(1, y1)));
            const longitude = Math.atan2(vx, z1) + angle;
            const toMeridian = Math.abs(longitude / meridianStep - Math.round(longitude / meridianStep)) * meridianStep * Math.cos(latitude);
            const toParallel = Math.abs(latitude / parallelStep - Math.round(latitude / parallelStep)) * parallelStep;
            line = Math.max(1 - smoothstep(0.018, 0.07, toMeridian), 0.6 * (1 - smoothstep(0.012, 0.05, toParallel)));
            const lambert = Math.max(0, vx * light[0] + vy * light[1] + vz * light[2]);
            tone = 0.1 + 0.36 * lambert + 0.7 * line * (0.3 + 0.7 * vz) + near * 0.45;
          }
          const size = Math.min(1, tone) * spacing * 0.5;
          if (size < 0.4) continue;
          const target = line > 0.45 ? lines : body;
          target.moveTo(x + size, y);
          target.arc(x, y, size, 0, Math.PI * 2);
        }
      }
      context.fillStyle = 'rgba(141, 147, 245, 0.62)';
      context.fill(body);
      context.fillStyle = '#e4e6ff';
      context.fill(lines);

      const markerLongitude = 0.6 - angle;
      const x1 = Math.sin(markerLongitude);
      const z1 = Math.cos(markerLongitude);
      const depth = z1 * cosTilt;
      if (depth > 0) {
        const mx = cx + x1 * radius;
        const my = cy + z1 * sinTilt * radius;
        const glow = context.createRadialGradient(mx, my, 0, mx, my, 18);
        glow.addColorStop(0, 'rgba(246, 247, 249, 0.55)');
        glow.addColorStop(1, 'rgba(246, 247, 249, 0)');
        context.fillStyle = glow;
        context.fillRect(mx - 18, my - 18, 36, 36);
        context.beginPath();
        context.arc(mx, my, 4.5, 0, Math.PI * 2);
        context.fillStyle = '#f6f7f9';
        context.fill();
      }
    };

    const resize = () => {
      const rect = canvas.getBoundingClientRect();
      const ratio = Math.min(window.devicePixelRatio || 1, 2);
      width = rect.width;
      height = rect.height;
      canvas.width = Math.round(width * ratio);
      canvas.height = Math.round(height * ratio);
      context.setTransform(ratio, 0, 0, ratio, 0, 0);
      draw();
    };

    const tick = (time: number) => {
      if (last) angle += Math.min(time - last, 64) * 0.00016;
      last = time;
      draw();
      frame = requestAnimationFrame(tick);
    };

    const onMove = (event: PointerEvent) => {
      const rect = canvas.getBoundingClientRect();
      pointer.x = event.clientX - rect.left;
      pointer.y = event.clientY - rect.top;
    };
    const onLeave = () => {
      pointer.x = -1e4;
      pointer.y = -1e4;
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
  }, [live]);

  return <canvas ref={canvasRef} className={className} aria-hidden="true" />;
}
