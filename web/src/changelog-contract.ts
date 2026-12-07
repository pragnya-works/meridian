export const changelogApiPath = '/api/changelog';

export const changelogLanes = ['planned', 'building', 'shipped'] as const;
export type ChangelogLane = (typeof changelogLanes)[number];

export const changelogPriorities = ['urgent', 'high', 'medium', 'low', 'none'] as const;
export type ChangelogPriority = (typeof changelogPriorities)[number];

export type ChangelogItem = {
  id: string;
  identifier: string;
  title: string;
  lane: ChangelogLane;
  stateName: string;
  priority: ChangelogPriority;
  phase: string | null;
  createdAt: string;
  updatedAt: string;
  shippedAt: string | null;
};

export type ChangelogResponse = {
  items: ChangelogItem[];
  generatedAt: string;
};

export type CreateChangelogItemInput = {
  title: string;
  lane: ChangelogLane;
  priority: ChangelogPriority;
};

export type UpdateChangelogItemInput = Partial<CreateChangelogItemInput>;

export type ChangelogErrorResponse = {
  error?: {
    code?: string;
    message?: string;
  };
};
