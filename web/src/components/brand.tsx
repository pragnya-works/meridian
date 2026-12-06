/**
 * The Meridian mark: a disc split along a meridian, its accent half raised
 * ahead. This is the small drawing from `design/brand/generate.py`, hinted to a
 * 32 px grid. The left half takes the text color; set `--mark-accent` to recolor
 * the right half on dark surfaces.
 */
export function BrandMark({ size = 20, className }: { size?: number; className?: string }) {
  return (
    <svg className={className} width={size} height={size} viewBox="0 0 32 32" aria-hidden="true" focusable="false">
      <path fill="currentColor" d="M15 31C7.68 31 1.75 25.07 1.75 17.75C1.75 10.43 7.68 4.5 15 4.5Z" />
      <path fill="var(--mark-accent, var(--accent, #5b60e6))" d="M17 1C24.32 1 30.25 6.93 30.25 14.25C30.25 21.57 24.32 27.5 17 27.5Z" />
    </svg>
  );
}
