import type pg from "pg";
export const VACUUM_TABLES: string[];
export interface CompactAllSummary {
  ruleVersion: number;
  dryRun: boolean;
  archivedSkipped: number;
  projects: {
    projectId: string;
    ownerId: string | null;
    status: "pending" | "skipped_no_owner" | "would_compact" | "compacted" | "failed";
    counts?: Record<string, number>;
    error?: string;
  }[];
  vacuum: string;
  databaseBytesBefore: number;
  databaseBytesAfter: number;
  failed: number;
}
export function compactAll(
  pool: pg.Pool,
  options?: {
    dryRun?: boolean;
    statementTimeoutMs?: number;
    lockTimeoutMs?: number;
    projectIds?: string[];
  },
): Promise<CompactAllSummary>;
