export interface Manifest {
  serverVersion: string;
  latestMigration: string | null;
  migrationCount: number;
  tables: Record<string, number>;
}
type Comparable = Pick<Manifest, "latestMigration" | "migrationCount" | "tables">;
type Queryable = {
  query(sql: string, values?: unknown[]): Promise<{ rows: unknown[]; rowCount: number | null }>;
};

export function pgBinary(name: string): string;
export function pgEnvFromUrl(url: string): Record<string, string>;
export function parseAgeRecipient(value: string | undefined): string;
export function pgDumpVersion(): Promise<string>;
export function collectManifest(client: Queryable): Promise<Manifest>;
export function compareManifest(expected: Comparable, actual: Comparable): string[];
export function dumpWithManifest(options: { url: string; file: string }): Promise<Manifest>;
export function restoreAndCollect(options: {
  adminUrl: string;
  database: string;
  file: string;
  standInRoles?: string[];
  afterRestore?: (client: Queryable) => Promise<void>;
}): Promise<Manifest>;
export function relinkIdentities(client: Queryable): Promise<number>;
export function verifyRelink(
  client: Queryable,
): Promise<{ status: "pass" | "fail" | "skipped"; cleared: number }>;
