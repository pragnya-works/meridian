import { useId } from 'react';

/** The Meridian app icon: a periwinkle globe and meridian on a graphite tile. */
export function BrandMark({ size = 20, className }: { size?: number; className?: string }) {
  const tile = useId();
  return (
    <svg className={className} width={size} height={size} viewBox="0 0 32 32" aria-hidden="true" focusable="false">
      <defs>
        <linearGradient id={tile} x1="0" y1="0" x2="0" y2="1">
          <stop stopColor="#2b2f4d" />
          <stop offset="1" stopColor="#141627" />
        </linearGradient>
      </defs>
      <rect x="0.5" y="0.5" width="31" height="31" rx="7.5" fill={`url(#${tile})`} stroke="#474e74" />
      <circle cx="16" cy="16" r="9.6" fill="none" stroke="#8b93ff" strokeWidth="1.8" />
      <ellipse cx="16" cy="16" rx="4" ry="9.6" fill="none" stroke="#a5abff" strokeWidth="1.8" />
      <circle cx="20" cy="16" r="1.6" fill="#f6f7f9" />
    </svg>
  );
}
