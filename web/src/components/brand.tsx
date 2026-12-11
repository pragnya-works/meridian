import { sourceRepo } from '../links';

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

export function GitHubMark({ size = 16 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" fill="currentColor" aria-hidden="true" focusable="false">
      <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27s1.36.09 2 .27c1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.01 8.01 0 0 0 16 8c0-4.42-3.58-8-8-8Z" />
    </svg>
  );
}

export function HeaderSource() {
  return <a className="icon-button header-source" href={sourceRepo} aria-label="Meridian on GitHub"><GitHubMark size={16} /></a>;
}
