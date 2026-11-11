export const API_ROLES: string[];
export const GRANT_CHECK_SQL: string;
export const DATABASE_GRANTS_SQL: string;
export const READONLY_GRANTS_SQL: string;
export function rolesSqlTemplate(): string;
export function lockdownSql(): string;
export function localPath(name: string): string;
export function writeSecretFile(file: string, content: string): void;
export function loadSecrets(): {
  migrator: { password: string; verifier: string };
  runtime: { password: string; verifier: string };
  readonly?: { password: string; verifier: string };
  sessionSecret: string;
};
export function parsePort(value: string | number | undefined): number;
export function buildPoolerUrl(options: {
  role: string;
  password: string;
  projectRef: string;
  host: string;
  port?: number | string;
  database?: string;
  caPath: string;
}): string;
export function buildUrls(
  env: Record<string, string | undefined>,
  secrets: {
    migrator: { password: string };
    runtime: { password: string };
    readonly?: { password: string };
  },
): { migrator: string; runtime: string; readonly?: string };
export function buildCiMigratorUrl(env: Record<string, string | undefined>): string;
export function runSupabaseMigration(
  pool: { query(sql: string): Promise<{ rows: unknown[] }> },
  migrate: (pool: never) => Promise<unknown>,
): Promise<unknown>;
export function assertTlsUrl(value: string): string;
export function maskUrl(value: string): string;
export function splitParts(sql: string): Record<string, string>;
export function renderRolesSql(
  template: string,
  verifiers: { migratorVerifier: string; runtimeVerifier: string; readonlyVerifier: string },
): string;
export interface GrantViolation {
  kind: string;
  object: string;
  grantee: string;
  privilege: string;
  severity: "FATAL" | "WARNING";
}
export function findGrantViolations(client: {
  query(sql: string): Promise<{ rows: unknown[] }>;
}): Promise<GrantViolation[]>;
export function failures(rows: GrantViolation[], strict?: boolean): GrantViolation[];
export function formatViolations(rows: GrantViolation[]): string;
