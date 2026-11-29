import { randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import pg from "pg";

/** Applied in order; after Phase 0 merges this list is append-only (AGENTS.md). */
export const MIGRATIONS = [
  "001_init.sql",
  "002_review_status_guard.sql",
  "003_source_identities.sql",
  "004_project_identity.sql",
  "005_agent_access.sql",
  "006_typed_graph.sql",
  "007_whiteboards.sql",
  "008_board_agent_scopes.sql",
  "009_accounts_and_invitations.sql",
  "010_access_token_management.sql",
  "011_project_create.sql",
  "012_device_grants.sql",
  "013_project_lifecycle.sql",
  "014_document_pages.sql",
  "015_project_archived_guard.sql",
  "016_graph_candidate_reads.sql",
  "017_code_history_compaction.sql",
  "018_code_history_compaction_hardening.sql",
  "019_member_role_change.sql",
  "020_journal.sql",
  "021_node_public.sql",
  "022_project_settings.sql",
  "023_mcp_oauth.sql",
  "024_oauth_board_scopes.sql",
  "025_oauth_grant_per_project.sql",
] as const;

const BASELINE = "001_init.sql";
const RUNTIME_ROLE = "cboard_runtime";
const HISTORY = "schema_migrations";
/** Serializes concurrent migrators on one database (arbitrary constant key). */
const LOCK_KEY = 4_207_310_001;

export class MigrationError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "MigrationError";
  }
}

export interface MigrationResult {
  /** Files executed by this call. */
  applied: string[];
  /** Files recorded without executing, after the existing schema was verified. */
  baselined: string[];
}

export interface MigrateOptions {
  /**
   * A pool whose role may CREATE DATABASE, used only to build and drop the reference database
   * when an existing schema must be verified. Defaults to the owner role when it has CREATEDB.
   */
  admin?: pg.Pool;
  /** Stop after applying this migration (default: apply all). */
  target?: (typeof MIGRATIONS)[number];
}

function migrationSql(name: string): string {
  return readFileSync(new URL(`../migrations/${name}`, import.meta.url), "utf8");
}

// --- Baseline verification ---------------------------------------------------------------
// An existing database without history is accepted as "001 already applied" only if its
// catalog is identical to what 001_init.sql produces. The expected catalog is built by running
// 001 in a throwaway reference database (never in the target, not even in a rolled-back
// savepoint, because 001 changes public privileges and could mask drift). Both catalogs are
// read by the same query and compared entry by entry. Nothing is normalized: both databases
// hold the same schema names (`public`), so definitions compare verbatim.

/** Table privileges compared for the runtime role (MAINTAIN is PostgreSQL 17+ only). */
const PRIVILEGES = ["SELECT", "INSERT", "UPDATE", "DELETE", "TRUNCATE", "REFERENCES", "TRIGGER"];

/**
 * One row per catalog entry in schema public (the history table excluded): the section, a
 * stable key, and a JSON detail. Columns keep their order; constraints, indexes and triggers
 * use the server's own definitions; functions compare a body hash and their attributes.
 */
const CATALOG_SQL = `
WITH rel AS (
  SELECT c.oid, c.relname, c.relkind, c.relpersistence, c.relrowsecurity, c.relforcerowsecurity,
         c.reloptions, c.relowner, c.relacl
  FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
  WHERE n.nspname = 'public' AND c.relname NOT IN ($1::text, $1::text || '_pkey')
)
SELECT 'schema' AS section, 'public' AS key,
       jsonb_build_array(pg_get_userbyid(n.nspowner), n.nspacl::text)::text AS detail
  FROM pg_namespace n WHERE n.nspname = 'public'
UNION ALL
SELECT 'default_acl',
       pg_get_userbyid(d.defaclrole) || ':' || d.defaclobjtype::text || ':' || d.defaclnamespace::text,
       d.defaclacl::text
  FROM pg_default_acl d
  WHERE d.defaclnamespace = 0 OR d.defaclnamespace = 'public'::regnamespace
UNION ALL
SELECT 'relation', r.relname,
       jsonb_build_array(r.relkind::text, r.relpersistence::text, r.relrowsecurity,
                         r.relforcerowsecurity, r.reloptions::text, pg_get_userbyid(r.relowner),
                         r.relacl::text)::text
  FROM rel r
UNION ALL
SELECT 'column', r.relname || '.' || a.attname,
       jsonb_build_array(row_number() OVER (PARTITION BY r.oid ORDER BY a.attnum),
                         format_type(a.atttypid, a.atttypmod), a.attnotnull,
                         pg_get_expr(d.adbin, d.adrelid), a.attgenerated::text,
                         a.attidentity::text, a.attcollation::regcollation::text,
                         a.attacl::text)::text
  FROM rel r
  JOIN pg_attribute a ON a.attrelid = r.oid AND a.attnum > 0 AND NOT a.attisdropped
  LEFT JOIN pg_attrdef d ON d.adrelid = r.oid AND d.adnum = a.attnum
  WHERE r.relkind IN ('r', 'p', 'v', 'm', 'f')
UNION ALL
SELECT 'constraint', r.relname || '.' || k.conname,
       jsonb_build_array(k.contype::text, pg_get_constraintdef(k.oid), k.condeferrable,
                         k.condeferred, k.convalidated)::text
  FROM rel r JOIN pg_constraint k ON k.conrelid = r.oid
UNION ALL
SELECT 'index', r.relname,
       jsonb_build_array(pg_get_indexdef(i.indexrelid), i.indisvalid, i.indisready)::text
  FROM rel r JOIN pg_index i ON i.indexrelid = r.oid
UNION ALL
SELECT 'trigger', r.relname || '.' || t.tgname,
       jsonb_build_array(pg_get_triggerdef(t.oid), t.tgenabled::text)::text
  FROM rel r JOIN pg_trigger t ON t.tgrelid = r.oid WHERE NOT t.tgisinternal
UNION ALL
SELECT 'function', p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')',
       jsonb_build_array(p.prokind::text, pg_get_function_result(p.oid), l.lanname,
                         md5(p.prosrc), p.prosecdef, p.proconfig::text, p.provolatile::text,
                         p.proleakproof, p.proisstrict, p.proparallel::text,
                         pg_get_userbyid(p.proowner), p.proacl::text)::text
  FROM pg_proc p
  JOIN pg_namespace n ON n.oid = p.pronamespace AND n.nspname = 'public'
  JOIN pg_language l ON l.oid = p.prolang
UNION ALL
SELECT 'type', t.typname, jsonb_build_array(t.typtype::text, pg_get_userbyid(t.typowner))::text
  FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace AND n.nspname = 'public'
  WHERE t.typtype IN ('e', 'd', 'r', 'm')
UNION ALL
SELECT 'runtime_privileges', r.relname,
       (SELECT coalesce(jsonb_agg(p ORDER BY p), '[]'::jsonb)::text
          FROM unnest($3::text[]) AS p
         WHERE has_table_privilege($2::text, r.oid, p))
  FROM rel r WHERE r.relkind IN ('r', 'p', 'v', 'm', 'f')
`;

type Catalog = Map<string, string>;

async function readCatalog(client: pg.ClientBase): Promise<Catalog> {
  const result = await client.query<{ section: string; key: string; detail: string | null }>(
    CATALOG_SQL,
    [HISTORY, RUNTIME_ROLE, PRIVILEGES],
  );
  return new Map(result.rows.map((r) => [`${r.section} ${r.key}`, r.detail ?? "null"]));
}

/** Differences between the expected and the actual catalog, one human-readable line each. */
function diffCatalogs(expected: Catalog, actual: Catalog): string[] {
  const lines: string[] = [];
  for (const key of [...expected.keys()].sort()) {
    const have = actual.get(key);
    if (have === undefined) lines.push(`missing ${key}`);
    else if (have !== expected.get(key)) {
      lines.push(`different ${key}: expected ${String(expected.get(key))}, found ${have}`);
    }
  }
  for (const key of [...actual.keys()].sort()) {
    if (!expected.has(key)) lines.push(`unexpected ${key}`);
  }
  return lines;
}

/** A connection config for the same server and credentials as the owner pool. */
function connectionConfig(pool: pg.Pool, database: string): pg.ClientConfig {
  const { connectionString, ...rest } = pool.options;
  const config: pg.ClientConfig = { ...rest, database };
  if (connectionString) {
    const url = new URL(connectionString);
    url.pathname = `/${database}`;
    config.connectionString = url.toString();
  }
  return config;
}

const quoteIdent = (name: string): string => `"${name.replaceAll('"', '""')}"`;

/**
 * Runs `use` against a fresh database that holds exactly the result of applying 001_init.sql
 * as the owner role, then drops that database (also on failure). CREATE DATABASE needs a role
 * that may create databases: `options.admin` if given, else the owner role if it has CREATEDB
 * or is a superuser. With neither, the baseline cannot be verified and migrate fails closed.
 */
async function withReferenceDatabase<T>(
  owner: pg.Pool,
  target: pg.PoolClient,
  admin: pg.Pool | undefined,
  use: (reference: pg.Client) => Promise<T>,
): Promise<T> {
  const who = await target.query<{ name: string; can_create: boolean; database: string }>(
    `SELECT current_user::text AS name, current_database()::text AS database,
            (r.rolcreatedb OR r.rolsuper) AS can_create
       FROM pg_roles r WHERE r.rolname = current_user`,
  );
  const me = who.rows[0];
  if (!me) throw new MigrationError("cannot identify the migration owner role");
  let adminClient: pg.ClientBase;
  let releaseAdmin: () => Promise<void>;
  if (admin) {
    const pooled = await admin.connect();
    adminClient = pooled;
    releaseAdmin = () => {
      pooled.release();
      return Promise.resolve();
    };
  } else if (me.can_create) {
    const own = new pg.Client(connectionConfig(owner, me.database));
    await own.connect();
    adminClient = own;
    releaseAdmin = () => own.end();
  } else {
    throw new MigrationError(
      `cannot verify the existing database: role ${me.name} may not CREATE DATABASE and no ` +
        `admin pool was supplied, so ${BASELINE} cannot be applied to a reference database. ` +
        `Migration history was left untouched.`,
    );
  }
  const name = `cboard_ref_${randomBytes(8).toString("hex")}`;
  try {
    await adminClient.query(`CREATE DATABASE ${quoteIdent(name)} OWNER ${quoteIdent(me.name)}`);
    try {
      const reference = new pg.Client(connectionConfig(owner, name));
      await reference.connect();
      try {
        await reference.query(migrationSql(BASELINE));
        return await use(reference);
      } finally {
        await reference.end();
      }
    } finally {
      await adminClient.query(`DROP DATABASE IF EXISTS ${quoteIdent(name)} WITH (FORCE)`);
    }
  } finally {
    await releaseAdmin();
  }
}

/**
 * Fails closed unless the target's catalog equals the one 001_init.sql produces: columns
 * (type, nullability, default, generated, order), constraints, indexes, triggers (and enabled
 * state), functions (body hash, attributes), the runtime role's privileges on every table, and
 * no extra objects. The target is only read.
 */
async function verifyPhase0(
  owner: pg.Pool,
  client: pg.PoolClient,
  admin: pg.Pool | undefined,
): Promise<void> {
  const role = await client.query(`SELECT 1 FROM pg_roles WHERE rolname = $1`, [RUNTIME_ROLE]);
  if (role.rowCount === 0) {
    throw new MigrationError(`refusing to baseline ${BASELINE}: missing role ${RUNTIME_ROLE}`);
  }
  const expected = await withReferenceDatabase(owner, client, admin, readCatalog);
  const problems = diffCatalogs(expected, await readCatalog(client));
  if (problems.length > 0) {
    throw new MigrationError(
      `refusing to baseline ${BASELINE}: the existing database is not the expected Phase 0 ` +
        `schema and migration history was left untouched:\n  ${problems.join("\n  ")}`,
    );
  }
}

async function column(client: pg.PoolClient, sql: string, params: unknown[] = []) {
  const result = await client.query<{ v: string }>(sql, params);
  return result.rows.map((r) => r.v);
}

/** True when public holds any table, view, sequence or function other than the history table. */
async function hasObjects(client: pg.PoolClient): Promise<boolean> {
  const rows = await column(
    client,
    `SELECT c.relname AS v FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
     WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p', 'v', 'm', 'f', 'S')
       AND c.relname <> $1
     UNION ALL
     SELECT p.proname FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
     WHERE n.nspname = 'public'
     LIMIT 1`,
    [HISTORY],
  );
  return rows.length > 0;
}

/** Applied names, which must be a prefix of MIGRATIONS (unknown or out-of-order history fails). */
async function appliedHistory(client: pg.PoolClient): Promise<string[]> {
  const applied = await column(client, `SELECT name AS v FROM ${HISTORY} ORDER BY name`);
  const known = applied.every((name, i) => MIGRATIONS[i] === name);
  if (!known) {
    throw new MigrationError(
      `migration history [${applied.join(", ")}] is not a prefix of [${MIGRATIONS.join(", ")}]`,
    );
  }
  return applied;
}

/**
 * Applies pending migrations with migration-owner credentials, never the runtime role. Each
 * migration and its history row commit together in one transaction on one client; a rerun
 * is a no-op. A database that already has objects but no history is baselined at 001 only
 * after verifyPhase0() matches it exactly; anything else fails closed with no history written.
 */
export async function migrate(
  ownerPool: pg.Pool,
  options: MigrateOptions = {},
): Promise<MigrationResult> {
  const result: MigrationResult = { applied: [], baselined: [] };
  for (const name of MIGRATIONS) {
    const client = await ownerPool.connect();
    let broken: Error | undefined;
    try {
      await client.query("BEGIN");
      await client.query(`SELECT pg_advisory_xact_lock($1)`, [LOCK_KEY]);
      await client.query(
        `CREATE TABLE IF NOT EXISTS ${HISTORY} (
           name text PRIMARY KEY,
           applied_at timestamptz NOT NULL DEFAULT now()
         )`,
      );
      // Owner-only: the runtime role (and PUBLIC) get nothing on the history table.
      await client.query(`REVOKE ALL ON ${HISTORY} FROM PUBLIC`);
      const applied = await appliedHistory(client);
      if (applied.includes(name)) {
        await client.query("COMMIT");
        continue;
      }
      if (name === BASELINE && applied.length === 0 && (await hasObjects(client))) {
        await verifyPhase0(ownerPool, client, options.admin);
        result.baselined.push(name);
      } else {
        await client.query(migrationSql(name));
        result.applied.push(name);
      }
      await client.query(`INSERT INTO ${HISTORY} (name) VALUES ($1)`, [name]);
      await client.query("COMMIT");
    } catch (error) {
      try {
        await client.query("ROLLBACK");
      } catch (rollbackError) {
        broken = new AggregateError(
          [error, rollbackError],
          `migration ${name} failed and its transaction could not be rolled back`,
        );
        throw broken;
      }
      throw error;
    } finally {
      // A connection whose rollback failed is discarded rather than returned to the pool.
      client.release(broken);
    }
    if (name === options.target) break;
  }
  return result;
}
