type Queryable = {
  query(sql: string, values?: unknown[]): Promise<{ rows: Record<string, unknown>[] }>;
};
export interface CompactionReport {
  ruleVersion: number;
  dryRun: true;
  note: string;
  projects: {
    projectId: string;
    totals: {
      nodeRevisions: number;
      nodeProvenance: number;
      edgeRevisions: number;
      edgeProvenance: number;
      estimatedBytes: number;
    };
    nodes: Record<string, unknown>[];
    edges: Record<string, unknown>[];
    headExclusions: Record<string, unknown>[];
    ownershipAmbiguities: { nodes: Record<string, unknown>[]; edges: Record<string, unknown>[] };
    retention: Record<string, unknown> | null;
  }[];
  dependencyChecks: Record<string, number>;
}
export const REPORT_SQL: string;
export const PROJECTS_SQL: string;
export function dryRunReport(
  client: Queryable,
  projectIds?: string[],
  options?: { statementTimeoutMs?: number },
): Promise<CompactionReport>;
