type Queryable = { query(sql: string, values?: unknown[]): Promise<{ rows: unknown[] }> };
type Row = Record<string, unknown>;
export interface ProjectData {
  projectId: string;
  tables: Record<string, Row[]>;
}
export type Summary = Record<string, { rows: number; digest: string }>;

export const TABLES: { name: string; scope: string; key: string }[];
export const SUSPENDED_TRIGGERS: [string, string][];
export function assertUuid(value: unknown, label: string): string;
export function exportProject(client: Queryable, projectId: string): Promise<ProjectData>;
export function remapProject(
  exported: ProjectData,
  ownerId: string,
): ProjectData & { droppedUsers: string[] };
export function summarize(data: ProjectData): Summary;
export function compareSummaries(expected: Summary, actual: Summary): string[];
export function projectExists(client: Queryable, projectId: string): Promise<boolean>;
export function importProject(client: Queryable, data: ProjectData, ownerId: string): Promise<void>;
export function targetLeaks(
  client: Queryable,
  projectId: string,
  ownerId: string,
): Promise<string[]>;
export function copyProject(options: {
  source: Queryable;
  target: Queryable;
  projectId: string;
  ownerId: string;
  dryRun?: boolean;
}): Promise<{
  outcome: "copied" | "already-copied" | "would-copy";
  summary: Summary;
  droppedUsers: string[];
}>;
export function verifyCopy(options: {
  source: Queryable;
  target: Queryable;
  projectId: string;
  ownerId: string;
}): Promise<string[]>;
