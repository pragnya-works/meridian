import {
  QueryClient,
  QueryClientProvider,
  useMutation,
  useQuery,
  useQueryClient,
} from '@tanstack/react-query';
import { useEffect, useMemo, useState, type FormEvent } from 'react';
import {
  changelogLanes,
  changelogPriorities,
  type ChangelogItem,
  type ChangelogLane,
  type ChangelogPriority,
  type ChangelogResponse,
  type CreateChangelogItemInput,
  type UpdateChangelogItemInput,
} from '@/changelog-contract';
import {
  authorizeChangelogOwner,
  ChangelogApiError,
  changelogQueryKey,
  createChangelogItem,
  fetchChangelog,
  updateChangelogItem,
} from '@/changelog-api';
import { cn } from '@/lib/utils';
import { macosDownload, setupGuideUrl } from '../links';
import { BrandMark } from './brand';
import { ColorSchemeToggle } from './color-scheme-toggle';
import { HeaderDownload } from './header-download';
import { Icon } from './icons';
import { ToastProvider, useToast } from './toast';

const ownerSessionKey = 'meridian-changelog-owner';

const laneCopy: Record<ChangelogLane, { title: string; description: string }> = {
  planned: { title: 'Planned', description: 'Committed work still ahead' },
  building: { title: 'Building', description: 'Work moving right now' },
  shipped: { title: 'Shipped', description: 'Finished and released' },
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

function replaceItem(response: ChangelogResponse | undefined, item: ChangelogItem, replaceId = item.id) {
  if (!response) return response;
  const items: ChangelogItem[] = [];
  let inserted = false;
  for (const entry of response.items) {
    if (entry.id === replaceId) {
      items.push(item);
      inserted = true;
    } else if (entry.id !== item.id) {
      items.push(entry);
    }
  }
  if (!inserted) items.unshift(item);
  return { ...response, items };
}

function optimisticUpdate(response: ChangelogResponse | undefined, id: string, input: UpdateChangelogItemInput) {
  if (!response) return response;
  return {
    ...response,
    items: response.items.map((item) => {
      if (item.id !== id) return item;
      return {
        ...item,
        title: input.title ?? item.title,
        priority: input.priority ?? item.priority,
        lane: input.lane ?? item.lane,
        stateName: input.lane ? laneCopy[input.lane].title : item.stateName,
        updatedAt: new Date().toISOString(),
        shippedAt: input.lane === 'shipped' ? new Date().toISOString() : input.lane ? null : item.shippedAt,
      };
    }),
  };
}

const relativeFormatter = new Intl.RelativeTimeFormat(undefined, { numeric: 'auto' });
const fullDateFormatter = new Intl.DateTimeFormat(undefined, { month: 'long', day: 'numeric', year: 'numeric' });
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

function fullDate(value: string) {
  return fullDateFormatter.format(new Date(value));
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

function chapterSummary(chapter: Chapter) {
  if (chapter.items.some((item) => item.lane === 'building')) return 'Active work and the features queued behind it.';
  if (chapter.items.some((item) => item.lane === 'planned')) return 'Committed work still ahead.';
  return 'Finished and released.';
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

function RenameForm({ item, busy, onRename, onClose }: {
  item: ChangelogItem;
  busy: boolean;
  onRename(title: string): void;
  onClose(): void;
}) {
  const [title, setTitle] = useState(item.title);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (title.trim() && title.trim() !== item.title) onRename(title.trim());
    else onClose();
  };
  return (
    <form className="rename-form" onSubmit={submit}>
      <input value={title} onChange={(event) => setTitle(event.target.value)} aria-label={`Rename ${item.title}`} maxLength={160} />
      <div className="rename-actions">
        <button className="btn btn-primary" type="submit" disabled={busy}>Save</button>
        <button className="btn btn-outline" type="button" onClick={onClose}>Cancel</button>
      </div>
    </form>
  );
}

function ReleaseItem({ item, owner, busy, onUpdate }: {
  item: ChangelogItem;
  owner: boolean;
  busy: boolean;
  onUpdate(id: string, input: UpdateChangelogItemInput): void;
}) {
  const [renaming, setRenaming] = useState(false);
  const optimistic = item.id.startsWith('optimistic-');
  return (
    <article className={cn('release-item', (busy || optimistic) && 'is-syncing')} data-lane={item.lane}>
      <div className="release-status" aria-label={laneCopy[item.lane].title}>
        <span className="status-dot" data-lane={item.lane} />
        <span>{laneCopy[item.lane].title}</span>
      </div>
      <div className="release-copy">
        <div className="release-kicker">
          <span>{item.identifier}</span>
          <span>{priorityLabel[item.priority]}</span>
        </div>
        {renaming ? (
          <RenameForm
            item={item}
            busy={busy}
            onClose={() => setRenaming(false)}
            onRename={(title) => {
              onUpdate(item.id, { title });
              setRenaming(false);
            }}
          />
        ) : (
          <h3>{item.title}</h3>
        )}
        <p>
          <span className="state-name">{item.stateName}</span>
          <time dateTime={item.lane === 'shipped' ? item.shippedAt ?? item.updatedAt : item.updatedAt}>{itemDate(item)}</time>
        </p>
      </div>
      {owner && !optimistic && !renaming && (
        <div className="release-tools">
          <label className="move-control">
            <span>Move</span>
            <select
              value={item.lane}
              aria-label={`Move ${item.title}`}
              disabled={busy}
              onChange={(event) => {
                const lane = event.target.value as ChangelogLane;
                if (lane !== item.lane) onUpdate(item.id, { lane });
              }}
            >
              {changelogLanes.map((lane) => <option key={lane} value={lane}>{laneCopy[lane].title}</option>)}
            </select>
          </label>
          <button type="button" className="icon-button card-edit" aria-label={`Rename ${item.title}`} disabled={busy} onClick={() => setRenaming(true)}>
            <Icon name="pencil-simple" size={13} />
          </button>
        </div>
      )}
    </article>
  );
}

function OwnerAccess({ token, onToken }: { token: string | null; onToken(token: string | null): void }) {
  const toast = useToast();
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState('');
  const authorize = useMutation({
    mutationFn: (nextToken: string) => authorizeChangelogOwner(nextToken),
    onSuccess(_, nextToken) {
      sessionStorage.setItem(ownerSessionKey, nextToken);
      onToken(nextToken);
      setDraft('');
      setOpen(false);
      toast('Owner mode enabled');
    },
    onError(error) {
      toast(error instanceof Error ? error.message : 'Owner access failed', false);
    },
  });

  if (token) {
    return (
      <div className="owner-access is-owner">
        <span className="owner-badge"><Icon name="shield-check" size={13} />Owner mode</span>
        <button type="button" className="text-link" onClick={() => {
          sessionStorage.removeItem(ownerSessionKey);
          onToken(null);
        }}>Sign out</button>
      </div>
    );
  }

  return (
    <div className="owner-access">
      {!open ? (
        <button type="button" className="text-link owner-open" onClick={() => setOpen(true)}>
          <Icon name="shield" size={14} />Manage
        </button>
      ) : (
        <form className="owner-form" onSubmit={(event) => {
          event.preventDefault();
          if (draft) authorize.mutate(draft);
        }}>
          <label>
            <span>Owner key</span>
            <input type="password" value={draft} onChange={(event) => setDraft(event.target.value)} autoComplete="off" />
          </label>
          <button className="btn btn-primary" type="submit" disabled={!draft || authorize.isPending}>{authorize.isPending ? 'Checking' : 'Unlock'}</button>
          <button className="btn btn-outline" type="button" onClick={() => setOpen(false)}>Cancel</button>
        </form>
      )}
    </div>
  );
}

function CreateFeature({ disabled, onCreate }: { disabled: boolean; onCreate(input: CreateChangelogItemInput): void }) {
  const [open, setOpen] = useState(false);
  const [title, setTitle] = useState('');
  const [lane, setLane] = useState<ChangelogLane>('planned');
  const [priority, setPriority] = useState<ChangelogPriority>('none');
  const canSubmit = title.trim().length >= 3 && !disabled;

  if (!open) {
    return <button type="button" className="btn btn-outline add-feature" onClick={() => setOpen(true)}><Icon name="plus" size={14} />Add feature</button>;
  }

  return (
    <form className="create-card" onSubmit={(event) => {
      event.preventDefault();
      if (!canSubmit) return;
      onCreate({ title: title.trim(), lane, priority });
      setTitle('');
      setLane('planned');
      setPriority('none');
      setOpen(false);
    }}>
      <label>
        <span>Feature</span>
        <input value={title} onChange={(event) => setTitle(event.target.value)} placeholder="What are we shipping?" maxLength={160} />
      </label>
      <div className="create-grid">
        <label>
          <span>Lane</span>
          <select value={lane} onChange={(event) => setLane(event.target.value as ChangelogLane)}>
            {changelogLanes.map((laneName) => <option key={laneName} value={laneName}>{laneCopy[laneName].title}</option>)}
          </select>
        </label>
        <label>
          <span>Priority</span>
          <select value={priority} onChange={(event) => setPriority(event.target.value as ChangelogPriority)}>
            {changelogPriorities.map((priorityName) => <option key={priorityName} value={priorityName}>{priorityLabel[priorityName]}</option>)}
          </select>
        </label>
      </div>
      <div className="create-actions">
        <button className="btn btn-primary" type="submit" disabled={!canSubmit}>{disabled ? 'Adding' : 'Add feature'}</button>
        <button className="btn btn-outline" type="button" onClick={() => setOpen(false)}>Cancel</button>
      </div>
    </form>
  );
}

function indexTitle(title: string) {
  const [lead] = title.split(':', 1);
  return /^phase\s+\d+$/i.test(lead.trim()) ? lead.trim() : title;
}

function ReleaseIndex({ chapters }: { chapters: Chapter[] }) {
  if (!chapters.length) return null;
  return (
    <nav className="release-index" aria-label="Changelog chapters">
      <div className="release-index-inner">
        {chapters.map((chapter) => (
          <a href={`#${chapter.id}`} key={chapter.id}>
            <span>{indexTitle(chapter.title)}</span>
          </a>
        ))}
      </div>
    </nav>
  );
}

function ChangelogView() {
  const toast = useToast();
  const queryClient = useQueryClient();
  const [token, setToken] = useState<string | null>(null);
  const query = useQuery({
    queryKey: changelogQueryKey,
    queryFn: ({ signal }) => fetchChangelog({ signal }),
    refetchInterval: 60_000,
  });

  useEffect(() => {
    setToken(sessionStorage.getItem(ownerSessionKey));
  }, []);

  const ownerError = (error: unknown, fallback: string) => {
    if (error instanceof ChangelogApiError && error.status === 401) {
      sessionStorage.removeItem(ownerSessionKey);
      setToken(null);
      toast('Owner key expired', false);
      return;
    }
    toast(error instanceof Error ? error.message : fallback, false);
  };

  const updateMutation = useMutation({
    mutationFn: ({ id, input }: { id: string; input: UpdateChangelogItemInput }) => updateChangelogItem(id, input, token ?? ''),
    onMutate: async ({ id, input }) => {
      await queryClient.cancelQueries({ queryKey: changelogQueryKey });
      const previousItem = queryClient.getQueryData<ChangelogResponse>(changelogQueryKey)?.items.find((item) => item.id === id);
      queryClient.setQueryData<ChangelogResponse>(changelogQueryKey, (old) => optimisticUpdate(old, id, input));
      return { previousItem };
    },
    onError(error, variables, context) {
      const rollbackItem = context?.previousItem;
      if (rollbackItem) {
        queryClient.setQueryData<ChangelogResponse>(changelogQueryKey, (old) => replaceItem(old, rollbackItem, variables.id));
      }
      ownerError(error, 'The change did not save');
    },
    onSuccess({ item }) {
      queryClient.setQueryData<ChangelogResponse>(changelogQueryKey, (old) => replaceItem(old, item));
    },
    onSettled() {
      void queryClient.invalidateQueries({ queryKey: changelogQueryKey });
    },
  });

  const createMutation = useMutation({
    mutationFn: (input: CreateChangelogItemInput) => createChangelogItem(input, token ?? ''),
    onMutate: async (input) => {
      await queryClient.cancelQueries({ queryKey: changelogQueryKey });
      const now = new Date().toISOString();
      const optimistic: ChangelogItem = {
        id: `optimistic-${crypto.randomUUID()}`,
        identifier: 'Draft',
        title: input.title,
        lane: input.lane,
        stateName: laneCopy[input.lane].title,
        priority: input.priority,
        phase: null,
        createdAt: now,
        updatedAt: now,
        shippedAt: input.lane === 'shipped' ? now : null,
      };
      queryClient.setQueryData<ChangelogResponse>(changelogQueryKey, (old) => old ? { ...old, items: [optimistic, ...old.items] } : old);
      return { optimisticId: optimistic.id };
    },
    onError(error, _input, context) {
      if (context) {
        queryClient.setQueryData<ChangelogResponse>(changelogQueryKey, (old) => old ? {
          ...old,
          items: old.items.filter((item) => item.id !== context.optimisticId),
        } : old);
      }
      ownerError(error, 'The feature was not added');
    },
    onSuccess({ item }, _input, context) {
      queryClient.setQueryData<ChangelogResponse>(changelogQueryKey, (old) => replaceItem(old, item, context.optimisticId));
    },
    onSettled() {
      void queryClient.invalidateQueries({ queryKey: changelogQueryKey });
    },
  });

  const chapters = useMemo(() => chaptersFor(query.data?.items ?? []), [query.data?.items]);
  const counts = useMemo(() => {
    const result = { planned: 0, building: 0, shipped: 0 } as Record<ChangelogLane, number>;
    for (const item of query.data?.items ?? []) result[item.lane] += 1;
    return result;
  }, [query.data?.items]);
  const generatedAt = query.data?.generatedAt;

  return (
    <>
      <a className="skip-link" href="#main">Skip to content</a>
      <ChangelogHeader />
      <main id="main" className="changelog-main" tabIndex={-1}>
        <section className="changelog-hero" aria-labelledby="changelog-title">
          <p className="hero-eyebrow"><i />Live from the Meridian project</p>
          <h1 id="changelog-title">What’s new in Meridian</h1>
          <p>Shipped work, active threads, and what is still ahead. Linear stays the source of truth; this page only exposes public tracking metadata.</p>
        </section>

        <ReleaseIndex chapters={chapters} />

        <div className="shell changelog-layout">
          <aside className="changelog-rail" aria-label="Sync and owner controls">
            <div className="sync-card" data-state={query.isError ? 'error' : query.isFetching ? 'syncing' : 'live'}>
              <span className="sync-dot" />
              <div>
                <strong>{query.isError ? 'Sync paused' : query.isFetching ? 'Syncing' : 'Linear sync'}</strong>
                <small>{generatedAt ? `Updated ${relativeTime(generatedAt)}` : 'Waiting for first sync'}</small>
              </div>
              <button type="button" className="icon-button" aria-label="Refresh changelog" onClick={() => void query.refetch()}>
                <Icon name="arrow-counter-clockwise" size={13} />
              </button>
            </div>
            <OwnerAccess token={token} onToken={setToken} />
            {query.data && (
              <dl className="release-counts">
                <div><dt>Building</dt><dd>{counts.building}</dd></div>
                <div><dt>Planned</dt><dd>{counts.planned}</dd></div>
                <div><dt>Shipped</dt><dd>{counts.shipped}</dd></div>
              </dl>
            )}
            {token && <CreateFeature disabled={createMutation.isPending} onCreate={(input) => createMutation.mutate(input)} />}
          </aside>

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
                  <div className="chapter-meta">
                    <time dateTime={chapter.latest}>{fullDate(chapter.latest)}</time>
                    <span>{chapter.items.length} {chapter.items.length === 1 ? 'update' : 'updates'}</span>
                  </div>
                  <h2 id={`${chapter.id}-title`}>{chapter.title}</h2>
                  <p className="chapter-summary">{chapterSummary(chapter)}</p>
                  <div className="chapter-items">
                    {chapter.items.map((item) => (
                      <ReleaseItem
                        key={item.id}
                        item={item}
                        owner={token !== null}
                        busy={updateMutation.isPending}
                        onUpdate={(id, input) => updateMutation.mutate({ id, input })}
                      />
                    ))}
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
      <ToastProvider>
        <ChangelogView />
      </ToastProvider>
    </QueryClientProvider>
  );
}
