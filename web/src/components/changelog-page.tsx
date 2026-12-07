import {
  QueryClient,
  QueryClientProvider,
  useQuery,
} from '@tanstack/react-query';
import { useMemo } from 'react';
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
import { macosDownload, setupGuideUrl } from '../links';
import { BrandMark } from './brand';
import { ColorSchemeToggle } from './color-scheme-toggle';
import { HeaderDownload } from './header-download';
import { Icon } from './icons';

const laneCopy: Record<ChangelogLane, string> = {
  planned: 'Planned',
  building: 'Building',
  shipped: 'Shipped',
};

const priorityLabel: Record<ChangelogPriority, string> = {
  urgent: 'Urgent',
  high: 'High',
  medium: 'Medium',
  low: 'Low',
  none: 'No priority',
};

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

const relativeFormatter = new Intl.RelativeTimeFormat(undefined, { numeric: 'auto' });
const shortDateFormatter = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' });

function relativeTime(value: string) {
  const seconds = Math.round((Date.parse(value) - Date.now()) / 1000);
  const absolute = Math.abs(seconds);
  const units: [Intl.RelativeTimeFormatUnit, number][] = [
    ['day', 86_400],
    ['hour', 3_600],
    ['minute', 60],
  ];
  for (const [unit, size] of units) {
    if (absolute >= size) return relativeFormatter.format(Math.round(seconds / size), unit);
  }
  return 'just now';
}

function shortDate(value: string) {
  return shortDateFormatter.format(new Date(value));
}

function itemDate(item: ChangelogItem) {
  if (item.lane === 'shipped' && item.shippedAt) return `Shipped ${shortDate(item.shippedAt)}`;
  if (item.lane === 'building') return `Updated ${relativeTime(item.updatedAt)}`;
  return `Added ${relativeTime(item.createdAt)}`;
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
    return { id: slugify(title), title, items: sorted, latest } satisfies Chapter;
  });
  return chapters.sort((first, second) => {
    const firstActive = first.items.some((item) => item.lane === 'building') ? 0 : first.items.some((item) => item.lane === 'planned') ? 1 : 2;
    const secondActive = second.items.some((item) => item.lane === 'building') ? 0 : second.items.some((item) => item.lane === 'planned') ? 1 : 2;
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
      <div className="shell footer-inner">
        <a className="brand" href="/" aria-label="Meridian, home">
          <BrandMark size={18} />
          <span className="brand-name">Meridian</span>
        </a>
        <p>A local-first workspace for coding agents.</p>
        <nav aria-label="Footer navigation">
          <a href={setupGuideUrl}>Setup guide</a>
          <a href={macosDownload}>Download</a>
        </nav>
      </div>
    </footer>
  );
}

function FeedSkeleton() {
  return (
    <div className="feed-skeleton" aria-hidden="true">
      {[0, 1].map((chapter) => (
        <section className="skeleton-chapter" key={chapter}>
          <span className="skeleton-date" />
          <strong />
          {Array.from({ length: chapter + 2 }, (_, index) => <small key={index} />)}
        </section>
      ))}
    </div>
  );
}

function ReleaseItem({ item }: { item: ChangelogItem }) {
  return (
    <article className="release-item" data-lane={item.lane}>
      <div className="release-copy">
        <div className="release-kicker">
          <span className="release-status" aria-label={laneCopy[item.lane]}>
            <span className="status-dot" data-lane={item.lane} />
            <span>{laneCopy[item.lane]}</span>
          </span>
          <span className="release-id">{item.identifier}</span>
          <span>{priorityLabel[item.priority]}</span>
        </div>
        <h3>{item.title}</h3>
        <p>
          <time dateTime={item.lane === 'shipped' ? item.shippedAt ?? item.updatedAt : item.updatedAt}>{itemDate(item)}</time>
        </p>
      </div>
    </article>
  );
}

function ChangelogView() {
  const query = useQuery({
    queryKey: changelogQueryKey,
    queryFn: ({ signal }) => fetchChangelog({ signal }),
    refetchInterval: 60_000,
  });

  const chapters = useMemo(() => chaptersFor(query.data?.items ?? []), [query.data?.items]);

  return (
    <>
      <a className="skip-link" href="#main">Skip to content</a>
      <ChangelogHeader />
      <main id="main" className="changelog-main" tabIndex={-1}>
        <section className="changelog-hero" aria-labelledby="changelog-title">
          <p className="hero-eyebrow"><i />Public roadmap</p>
          <h1 id="changelog-title">What’s new in Meridian</h1>
          <p>Shipped work, active threads, and what comes next.</p>
        </section>

        <div className="shell changelog-layout">
          <div className="release-feed">
            {query.isPending ? (
              <div role="status" aria-label="Loading changelog">
                <FeedSkeleton />
                <span className="loading-copy">Loading the roadmap</span>
              </div>
            ) : query.isError && !query.data ? (
              <section className="changelog-error" aria-labelledby="sync-error-title">
                <Icon name="warning" size={22} />
                <h2 id="sync-error-title">The roadmap could not sync.</h2>
                <p>{query.error instanceof Error ? query.error.message : 'Linear is unavailable.'}</p>
                <button type="button" className="btn btn-primary" onClick={() => void query.refetch()}>Try again</button>
              </section>
            ) : chapters.length ? (
              chapters.map((chapter) => (
                <section className="release-chapter" id={chapter.id} key={chapter.id} aria-labelledby={`${chapter.id}-title`}>
                  <h2 id={`${chapter.id}-title`}>{chapter.title}</h2>
                  <div className="chapter-items">
                    {chapter.items.map((item) => <ReleaseItem key={item.id} item={item} />)}
                  </div>
                </section>
              ))
            ) : (
              <section className="changelog-error">
                <h2>No public roadmap items yet.</h2>
                <p>When work is added to the Meridian Linear project, it will appear here.</p>
              </section>
            )}
          </div>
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
