import {
  QueryClient,
  QueryClientProvider,
  useQuery,
} from '@tanstack/react-query';
import { useMemo, useState, type CSSProperties } from 'react';
import type {
  ChangelogItem,
  ChangelogLane,
  ChangelogPriority,
} from '@/changelog-contract';
import {
  ChangelogApiError,
  changelogQueryKey,
  fetchChangelog,
} from '@/changelog-api';
import { macosDownload, setupGuideUrl, sourceLicense, sourceRepo } from '../links';
import { BrandMark, HeaderSource } from './brand';
import { ColorSchemeToggle } from './color-scheme-toggle';
import { HeaderDownload } from './header-download';
import { Icon } from './icons';

const priorityLabel: Record<ChangelogPriority, string | null> = {
  urgent: 'Urgent',
  high: 'High',
  medium: 'Medium',
  low: 'Low',
  none: null,
};

const priorityLevel: Record<ChangelogPriority, number> = {
  urgent: 3,
  high: 3,
  medium: 2,
  low: 1,
  none: 0,
};

/** Above this many items the per-item segments would be narrower than 2px in a 240px meter. */
const maxMeterSegments = 60;
const maxStagger = 8;

let client: QueryClient | undefined;

function changelogClient() {
  return client ??= new QueryClient({
    defaultOptions: {
      queries: {
        staleTime: 20_000,
        gcTime: typeof window === 'undefined' ? 0 : 10 * 60_000,
        retry(failureCount, error) {
          return !(error instanceof ChangelogApiError && error.status < 500) && failureCount < 2;
        },
      },
    },
  });
}

// The page copy is English, so dates and relative times use English too.
const relativeFormatter = new Intl.RelativeTimeFormat('en', { numeric: 'auto' });
const dayFormatter = new Intl.DateTimeFormat('en-US', { month: 'short', day: 'numeric' });
const dayYearFormatter = new Intl.DateTimeFormat('en-US', { month: 'short', day: 'numeric', year: 'numeric' });
const relativeUnits: [Intl.RelativeTimeFormatUnit, number][] = [
  ['year', 31_536_000],
  ['month', 2_592_000],
  ['week', 604_800],
  ['day', 86_400],
  ['hour', 3_600],
  ['minute', 60],
];

function relativeTime(value: string, now: number) {
  const seconds = Math.min(0, Math.round((Date.parse(value) - now) / 1000));
  const absolute = Math.abs(seconds);
  for (const [unit, size] of relativeUnits) {
    if (absolute >= size) return relativeFormatter.format(Math.round(seconds / size), unit);
  }
  return 'just now';
}

function shortDate(value: string, now: number) {
  const date = new Date(value);
  const formatter = date.getFullYear() === new Date(now).getFullYear() ? dayFormatter : dayYearFormatter;
  return formatter.format(date);
}

function priorityRank(priority: ChangelogPriority) {
  return { urgent: 0, high: 1, medium: 2, low: 3, none: 4 }[priority];
}

function laneRank(lane: ChangelogLane) {
  return { building: 0, planned: 1, shipped: 2 }[lane];
}

function compareItems(first: ChangelogItem, second: ChangelogItem) {
  const lane = laneRank(first.lane) - laneRank(second.lane);
  if (lane !== 0) return lane;
  if (first.lane === 'planned') {
    const priority = priorityRank(first.priority) - priorityRank(second.priority);
    if (priority !== 0) return priority;
  }
  return Date.parse(second.updatedAt) - Date.parse(first.updatedAt);
}

function slugify(value: string) {
  return value.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'roadmap';
}

type Chapter = {
  id: string;
  title: string;
  items: ChangelogItem[];
  latest: string;
  shipped: number;
  building: number;
};

function chaptersFor(items: ChangelogItem[]) {
  const groups = new Map<string, ChangelogItem[]>();
  for (const item of items) {
    const title = item.phase ?? 'Product roadmap';
    groups.set(title, [...(groups.get(title) ?? []), item]);
  }
  const chapters = [...groups.entries()].map(([title, chapterItems]) => {
    const sorted = [...chapterItems].sort(compareItems);
    const latest = sorted.reduce((newest, item) => {
      const value = item.shippedAt ?? item.updatedAt;
      return Date.parse(value) > Date.parse(newest) ? value : newest;
    }, sorted[0]?.updatedAt ?? new Date().toISOString());
    const shipped = sorted.filter((item) => item.lane === 'shipped').length;
    const building = sorted.filter((item) => item.lane === 'building').length;
    return { id: slugify(title), title, items: sorted, latest, shipped, building } satisfies Chapter;
  });
  return chapters.sort((first, second) => {
    const firstActive = first.building ? 0 : first.shipped < first.items.length ? 1 : 2;
    const secondActive = second.building ? 0 : second.shipped < second.items.length ? 1 : 2;
    if (firstActive !== secondActive) return firstActive - secondActive;
    return Date.parse(second.latest) - Date.parse(first.latest);
  });
}

function ChangelogHeader() {
  return (
    <header className="site-header">
      <div className="shell guide-shell guide-bar changelog-bar">
        <a className="brand" href="/" aria-label="Meridian, home">
          <BrandMark size={24} />
          <span className="brand-name">Meridian</span>
        </a>
        <nav className="changelog-nav" aria-label="Site navigation">
          <a href="/">Product</a>
          <a href={setupGuideUrl}>Setup guide</a>
        </nav>
        <div className="header-actions">
          <HeaderSource />
          <ColorSchemeToggle />
          <HeaderDownload />
        </div>
      </div>
    </header>
  );
}

function ChangelogFooter() {
  return (
    <footer className="site-footer changelog-footer">
      <div className="shell guide-shell footer-inner">
        <a className="brand" href="/" aria-label="Meridian, home">
          <BrandMark size={18} />
          <span className="brand-name">Meridian</span>
        </a>
        <p>A local-first workspace for coding agents.</p>
        <nav aria-label="Footer navigation">
          <a href={setupGuideUrl}>Setup guide</a>
          <a href={macosDownload}>Download</a>
          <a href={sourceRepo}>GitHub</a>
          <a href={sourceLicense}>MIT license</a>
        </nav>
      </div>
    </footer>
  );
}

function SyncLine({ generatedAt, now }: { generatedAt?: string; now: number }) {
  return (
    <div className="changelog-sync">
      {generatedAt ? (
        <>
          <i aria-hidden="true" />
          <span>Synced from Linear <time dateTime={generatedAt}>{relativeTime(generatedAt, now)}</time></span>
        </>
      ) : null}
    </div>
  );
}

/** An odd 15px box puts the centre at 7.5px, so the 1px rail at left 7px is centred on whole pixels. */
function StatusGlyph({ lane }: { lane: ChangelogLane }) {
  return (
    <svg className="release-glyph" data-lane={lane} width="15" height="15" viewBox="0 0 15 15" aria-hidden="true" focusable="false">
      {lane === 'shipped' ? (
        <>
          <circle cx="7.5" cy="7.5" r="7" fill="currentColor" />
          <path d="M4.6 7.7 6.6 9.7 10.4 5.7" fill="none" stroke="var(--page)" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
        </>
      ) : (
        <circle cx="7.5" cy="7.5" r="6.25" fill="none" stroke="currentColor" strokeWidth="1.5" {...(lane === 'planned' ? { pathLength: 24, strokeDasharray: '1.5 1.5' } : {})} />
      )}
      {lane === 'building' ? <path d="M7.5 3.75a3.75 3.75 0 0 1 0 7.5Z" fill="currentColor" /> : null}
    </svg>
  );
}

function PriorityBars({ priority }: { priority: ChangelogPriority }) {
  const level = priorityLevel[priority];
  return (
    <svg className="priority-bars" data-priority={priority} width="12" height="12" viewBox="0 0 12 12" aria-hidden="true" focusable="false">
      {[4, 7, 10].map((height, index) => (
        <rect key={height} x={1 + index * 4} y={11 - height} width="2" height={height} rx="0.5" data-on={index < level || undefined} />
      ))}
    </svg>
  );
}

function ReleaseStatus({ item, now }: { item: ChangelogItem; now: number }) {
  if (item.lane === 'shipped') {
    const shippedAt = item.shippedAt ?? item.updatedAt;
    return (
      <p className="release-status">
        <span>Shipped</span> <time dateTime={shippedAt}>{shortDate(shippedAt, now)}</time>
      </p>
    );
  }
  if (item.lane === 'building') {
    return (
      <p className="release-status">
        <span className="release-building">Building</span> · updated <time dateTime={item.updatedAt}>{relativeTime(item.updatedAt, now)}</time>
      </p>
    );
  }
  return <p className="release-status">Planned</p>;
}

function ReleaseItem({ item, order, now }: { item: ChangelogItem; order: number; now: number }) {
  const priority = item.lane === 'shipped' ? null : priorityLabel[item.priority];
  return (
    <article className="release-item" data-lane={item.lane} style={{ '--i': Math.min(order, maxStagger) } as CSSProperties}>
      <StatusGlyph lane={item.lane} />
      <h3>{item.title}</h3>
      <div className="release-line">
        <p className="release-meta">
          <span className="release-id">{item.identifier}</span>
          {priority ? <span className="release-priority"><PriorityBars priority={item.priority} />{priority}</span> : null}
        </p>
        <ReleaseStatus item={item} now={now} />
      </div>
    </article>
  );
}

/** Decorative: the caption beside it states the same progress as text, so screen readers hear it once. */
function ChapterMeter({ chapter }: { chapter: Chapter }) {
  const total = chapter.items.length;
  const planned = total - chapter.shipped - chapter.building;
  const lanes: [ChangelogLane, number][] = [['shipped', chapter.shipped], ['building', chapter.building], ['planned', planned]];
  const continuous = total > maxMeterSegments;
  const segments = continuous
    ? lanes.filter(([, count]) => count > 0).map(([lane, count]) => ({ lane, grow: count }))
    : lanes.flatMap(([lane, count]) => Array.from({ length: count }, () => ({ lane, grow: 1 })));
  return (
    <div className="chapter-meter" aria-hidden="true">
      {segments.map(({ lane, grow }, index) => (
        <span key={index} data-lane={lane} style={{ flexGrow: grow }} />
      ))}
    </div>
  );
}

function ChapterCaption({ chapter, now }: { chapter: Chapter; now: number }) {
  const total = chapter.items.length;
  if (chapter.shipped === total) {
    return <p className="chapter-caption">Complete · <time dateTime={chapter.latest}>{shortDate(chapter.latest, now)}</time></p>;
  }
  return (
    <p className="chapter-caption">
      {chapter.shipped} of {total} shipped{chapter.building ? ` · ${chapter.building} in progress` : null}
    </p>
  );
}

function ChapterTitle({ id, title }: { id: string; title: string }) {
  const split = title.indexOf(': ');
  if (split <= 0 || split + 2 >= title.length) return <h2 id={id} className="chapter-title">{title}</h2>;
  return (
    <h2 id={id} className="chapter-title">
      <span className="chapter-kicker">{title.slice(0, split)}<span className="chapter-colon">: </span></span>
      {title.slice(split + 2)}
    </h2>
  );
}

function ChapterHead({ chapter, now }: { chapter: Chapter; now: number }) {
  return (
    <div className="chapter-head">
      <ChapterTitle id={`${chapter.id}-title`} title={chapter.title} />
      <ChapterMeter chapter={chapter} />
      <ChapterCaption chapter={chapter} now={now} />
    </div>
  );
}

function ChapterSkeleton() {
  return (
    <div role="status" aria-label="Loading changelog" className="release-chapter chapter-skeleton">
      <div className="chapter-head" aria-hidden="true">
        <i className="skeleton-kicker" />
        <i className="skeleton-title" />
        <i className="skeleton-title skeleton-title-short" />
        <i className="skeleton-meter" />
        <i className="skeleton-caption" />
      </div>
      <div className="chapter-items" aria-hidden="true">
        {[64, 48, 72, 56].map((width) => (
          <div className="skeleton-row" key={width}>
            <i className="skeleton-glyph" />
            <i className="skeleton-line" style={{ width: `${width}%` }} />
            <i className="skeleton-meta" />
          </div>
        ))}
      </div>
    </div>
  );
}

function ChangelogView() {
  const query = useQuery({
    queryKey: changelogQueryKey,
    queryFn: ({ signal }) => fetchChangelog({ signal }),
    refetchInterval: 60_000,
  });
  const [reveal] = useState(() => query.isPending);

  const chapters = useMemo(() => chaptersFor(query.data?.items ?? []), [query.data?.items]);
  const now = query.dataUpdatedAt;
  let order = 0;

  return (
    <>
      <a className="skip-link" href="#main">Skip to content</a>
      <ChangelogHeader />
      <main id="main" className="shell guide-shell changelog-main" tabIndex={-1}>
        <div className="guide-intro changelog-intro">
          <p className="hero-eyebrow"><i />Changelog</p>
          <h1>What’s new in Meridian</h1>
          <p className="changelog-lede">Shipped work, active threads, and what comes next.</p>
          <SyncLine generatedAt={query.data?.generatedAt} now={now} />
        </div>

        <div className="changelog-feed" data-reveal={reveal || undefined}>
          {query.isPending ? (
            <ChapterSkeleton />
          ) : query.isError && !query.data ? (
            <section className="release-chapter changelog-state" aria-labelledby="sync-error-title">
              <div className="changelog-state-body">
                <Icon name="warning" size={20} />
                <h2 id="sync-error-title">The roadmap could not sync.</h2>
                <p>{query.error instanceof Error ? query.error.message : 'Linear is unavailable.'}</p>
                <button type="button" className="btn btn-outline" onClick={() => void query.refetch()}>Try again</button>
              </div>
            </section>
          ) : chapters.length ? (
            chapters.map((chapter) => (
              <section className="release-chapter" id={chapter.id} key={chapter.id} aria-labelledby={`${chapter.id}-title`}>
                <ChapterHead chapter={chapter} now={now} />
                <div className="chapter-items">
                  {chapter.items.map((item) => <ReleaseItem key={item.id} item={item} order={order++} now={now} />)}
                </div>
              </section>
            ))
          ) : (
            <section className="release-chapter changelog-state" aria-labelledby="empty-title">
              <div className="changelog-state-body">
                <h2 id="empty-title">No public roadmap items yet.</h2>
                <p>When work is added to the Meridian Linear project, it will appear here.</p>
              </div>
            </section>
          )}
        </div>
      </main>
      <ChangelogFooter />
    </>
  );
}

export function ChangelogPage() {
  return (
    <QueryClientProvider client={changelogClient()}>
      <ChangelogView />
    </QueryClientProvider>
  );
}
