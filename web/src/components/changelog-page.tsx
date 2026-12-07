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

const laneCopy: Record<ChangelogLane, { title: string; description: string; empty: string }> = {
  planned: {
    title: 'Planned',
    description: 'Committed work still ahead',
    empty: 'Nothing waiting in line.',
  },
  building: {
    title: 'Building',
    description: 'Work moving right now',
    empty: 'Nothing active at the moment.',
  },
  shipped: {
    title: 'Shipped',
    description: 'Finished and released',
    empty: 'No shipped entries yet.',
  },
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
  const exists = response.items.some((entry) => entry.id === replaceId);
  return {
    ...response,
    items: exists
      ? response.items.map((entry) => entry.id === replaceId ? item : entry)
      : [item, ...response.items],
  };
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

function relativeTime(value: string) {
  const seconds = Math.round((Date.parse(value) - Date.now()) / 1000);
  const absolute = Math.abs(seconds);
  const units: [Intl.RelativeTimeFormatUnit, number][] = [
    ['day', 86_400],
    ['hour', 3_600],
    ['minute', 60],
  ];
  const formatter = new Intl.RelativeTimeFormat(undefined, { numeric: 'auto' });
  for (const [unit, size] of units) {
    if (absolute >= size) return formatter.format(Math.round(seconds / size), unit);
  }
  return 'just now';
}

function fullDate(value: string) {
  return new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric', year: 'numeric' }).format(new Date(value));
}

function itemDate(item: ChangelogItem) {
  if (item.lane === 'shipped' && item.shippedAt) return `Shipped ${fullDate(item.shippedAt)}`;
  if (item.lane === 'building') return `Updated ${relativeTime(item.updatedAt)}`;
  return `Added ${relativeTime(item.createdAt)}`;
}

function priorityRank(priority: ChangelogPriority) {
  return { urgent: 0, high: 1, medium: 2, low: 3, none: 4 }[priority];
}

function compareItems(lane: ChangelogLane) {
  return (first: ChangelogItem, second: ChangelogItem) => {
    if (lane === 'planned') {
      const priority = priorityRank(first.priority) - priorityRank(second.priority);
      if (priority !== 0) return priority;
      return Date.parse(second.createdAt) - Date.parse(first.createdAt);
    }
    if (lane === 'building') return Date.parse(second.updatedAt) - Date.parse(first.updatedAt);
    return Date.parse(second.shippedAt ?? second.updatedAt) - Date.parse(first.shippedAt ?? first.updatedAt);
  };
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

function Metric({ value, label, detail, tone }: { value: number | undefined; label: string; detail: string; tone: ChangelogLane }) {
  return (
    <div className="changelog-metric" data-tone={tone}>
      <span className="metric-value">{value ?? '—'}</span>
      <span className="metric-label">{label}</span>
      <span className="metric-detail">{detail}</span>
    </div>
  );
}

function BoardSkeleton() {
  return (
    <div className="roadmap-board" aria-hidden="true">
      {changelogLanes.map((lane) => (
        <section className="roadmap-lane" key={lane}>
          <div className="lane-heading">
            <span className="lane-mark" />
            <div>
              <h2>{laneCopy[lane].title}</h2>
              <p>{laneCopy[lane].description}</p>
            </div>
          </div>
          <div className="roadmap-card skeleton-card">
            <span />
            <strong />
            <small />
          </div>
        </section>
      ))}
    </div>
  );
}

function LaneEmpty({ lane }: { lane: ChangelogLane }) {
  return (
    <div className="lane-empty">
      <Icon name={lane === 'shipped' ? 'check' : lane === 'building' ? 'lightning' : 'archive'} size={15} />
      <p>{laneCopy[lane].empty}</p>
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
      <input value={title} onChange={(event) => setTitle(event.target.value)} aria-label={`Rename ${item.title}`} maxLength={160} autoFocus />
      <div className="rename-actions">
        <button className="btn btn-primary" type="submit" disabled={busy}>Save</button>
        <button className="btn btn-outline" type="button" onClick={onClose}>Cancel</button>
      </div>
    </form>
  );
}

function RoadmapCard({ item, owner, busy, onUpdate }: {
  item: ChangelogItem;
  owner: boolean;
  busy: boolean;
  onUpdate(id: string, input: UpdateChangelogItemInput): void;
}) {
  const [renaming, setRenaming] = useState(false);
  const optimistic = item.id.startsWith('optimistic-');
  return (
    <article className={cn('roadmap-card', (busy || optimistic) && 'is-syncing')}>
      <div className="card-kicker">
        <span className="issue-key">{item.identifier}</span>
        <span className="priority-chip" data-priority={item.priority}>{priorityLabel[item.priority]}</span>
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
      <div className="card-meta">
        <span className="state-pill" data-lane={item.lane}>{item.stateName}</span>
        {item.phase && <span className="phase-label">{item.phase}</span>}
      </div>
      <div className="card-foot">
        <time dateTime={item.lane === 'shipped' ? item.shippedAt ?? item.updatedAt : item.updatedAt}>{itemDate(item)}</time>
        {owner && !optimistic && !renaming && (
          <div className="card-tools">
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
      </div>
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
        <button type="button" className="btn btn-outline" onClick={() => setOpen(true)}>
          <Icon name="shield" size={14} />Manage
        </button>
      ) : (
        <form className="owner-form" onSubmit={(event) => {
          event.preventDefault();
          if (draft) authorize.mutate(draft);
        }}>
          <label>
            <span>Owner key</span>
            <input type="password" value={draft} onChange={(event) => setDraft(event.target.value)} autoComplete="off" autoFocus />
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
    return <button type="button" className="btn btn-primary add-feature" onClick={() => setOpen(true)}><Icon name="plus" size={14} />Add feature</button>;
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
        <input value={title} onChange={(event) => setTitle(event.target.value)} placeholder="What are we shipping?" maxLength={160} autoFocus />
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
      const previous = queryClient.getQueryData<ChangelogResponse>(changelogQueryKey);
      queryClient.setQueryData<ChangelogResponse>(changelogQueryKey, (old) => optimisticUpdate(old, id, input));
      return { previous };
    },
    onError(error, _variables, context) {
      if (context?.previous) queryClient.setQueryData(changelogQueryKey, context.previous);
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
      const previous = queryClient.getQueryData<ChangelogResponse>(changelogQueryKey);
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
      return { previous, optimisticId: optimistic.id };
    },
    onError(error, _input, context) {
      if (context?.previous) queryClient.setQueryData(changelogQueryKey, context.previous);
      ownerError(error, 'The feature was not added');
    },
    onSuccess({ item }, _input, context) {
      queryClient.setQueryData<ChangelogResponse>(changelogQueryKey, (old) => replaceItem(old, item, context.optimisticId));
    },
    onSettled() {
      void queryClient.invalidateQueries({ queryKey: changelogQueryKey });
    },
  });

  const grouped = useMemo(() => {
    const entries = Object.fromEntries(changelogLanes.map((lane) => [lane, [] as ChangelogItem[]])) as Record<ChangelogLane, ChangelogItem[]>;
    for (const item of query.data?.items ?? []) entries[item.lane].push(item);
    for (const lane of changelogLanes) entries[lane].sort(compareItems(lane));
    return entries;
  }, [query.data?.items]);

  const generatedAt = query.data?.generatedAt;

  return (
    <>
      <a className="skip-link" href="#main">Skip to content</a>
      <ChangelogHeader />
      <main id="main" className="shell changelog-shell" tabIndex={-1}>
        <section className="changelog-hero" aria-labelledby="changelog-title">
          <div className="changelog-title-block">
            <p className="hero-eyebrow"><i />Live from the Meridian project</p>
            <h1 id="changelog-title">Changelog</h1>
            <p>What has shipped, what is moving, and what is still ahead. Linear stays the source of truth; this page only exposes the public tracking metadata.</p>
          </div>
          <div className="changelog-sidecar">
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
          </div>
        </section>

        {token && (
          <section className="owner-strip" aria-label="Owner controls">
            <div>
              <strong>Ship a new entry</strong>
              <p>Create a Linear issue in the Meridian project. It appears here as soon as the mutation returns.</p>
            </div>
            <CreateFeature disabled={createMutation.isPending} onCreate={(input) => createMutation.mutate(input)} />
          </section>
        )}

        <section className="changelog-metrics" aria-label="Roadmap summary">
          <Metric value={query.data ? grouped.shipped.length : undefined} label="Shipped" detail="finished entries" tone="shipped" />
          <Metric value={query.data ? grouped.building.length : undefined} label="Building" detail="active threads" tone="building" />
          <Metric value={query.data ? grouped.planned.length : undefined} label="Planned" detail="features ahead" tone="planned" />
        </section>

        {query.isPending ? (
          <div role="status" aria-label="Loading changelog">
            <BoardSkeleton />
            <span className="loading-copy">Loading the roadmap</span>
          </div>
        ) : query.isError && !query.data ? (
          <section className="changelog-error" aria-labelledby="sync-error-title">
            <Icon name="warning" size={22} />
            <h2 id="sync-error-title">The roadmap could not sync.</h2>
            <p>{query.error instanceof Error ? query.error.message : 'Linear is unavailable.'}</p>
            <button type="button" className="btn btn-primary" onClick={() => void query.refetch()}>Try again</button>
          </section>
        ) : (
          <div className="roadmap-board">
            {changelogLanes.map((lane) => (
              <section className="roadmap-lane" key={lane} aria-labelledby={`lane-${lane}`}>
                <div className="lane-heading">
                  <span className="lane-mark" data-lane={lane} />
                  <div>
                    <h2 id={`lane-${lane}`}>{laneCopy[lane].title}</h2>
                    <p>{laneCopy[lane].description}</p>
                  </div>
                  <span className="lane-count">{grouped[lane].length}</span>
                </div>
                <div className="lane-list">
                  {grouped[lane].length ? grouped[lane].map((item) => (
                    <RoadmapCard
                      key={item.id}
                      item={item}
                      owner={token !== null}
                      busy={updateMutation.isPending && updateMutation.variables?.id === item.id}
                      onUpdate={(id, input) => updateMutation.mutate({ id, input })}
                    />
                  )) : <LaneEmpty lane={lane} />}
                </div>
              </section>
            ))}
          </div>
        )}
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
