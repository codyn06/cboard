/* global URL, process */
// Shared helpers for the Supabase setup scripts: TLS-only pooler URLs, password masking, SQL
// templating and the Data API grant check. No network access and no secrets are logged here.
import { chmodSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { isScramVerifier } from "./scram.js";

export const API_ROLES = ["anon", "authenticated", "service_role"];

/** A file under .local/ (gitignored); CBOARD_SUPABASE_LOCAL_DIR relocates it, for tests. */
export function localPath(name) {
  const dir =
    process.env["CBOARD_SUPABASE_LOCAL_DIR"] ??
    fileURLToPath(new URL("../../.local/", import.meta.url));
  return path.join(dir, name);
}

/** Writes a secret file with mode 0600 even when it already existed (Windows: profile ACL). */
export function writeSecretFile(file, content) {
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, content, { mode: 0o600 });
  chmodSync(file, 0o600);
}

/** The secrets written by generate-secrets.js, with a clear message when absent. */
export function loadSecrets() {
  const file = localPath("supabase-roles.json");
  if (!existsSync(file)) {
    throw new Error(`${file} not found; run "npm run supabase:secrets" first`);
  }
  try {
    const secrets = JSON.parse(readFileSync(file, "utf8"));
    if (!secrets.migrator?.password || !secrets.runtime?.password) throw new Error("incomplete");
    return secrets;
  } catch {
    throw new Error(`${file} is not a valid secrets file; regenerate it with --force`);
  }
}

/** An integer 1-65535; undefined or empty means 5432. */
export function parsePort(value) {
  if (value === undefined || value === "") return 5432;
  if (!/^\d{1,5}$/.test(String(value)) || Number(value) < 1 || Number(value) > 65535) {
    throw new Error("SUPABASE_POOLER_PORT must be an integer from 1 to 65535");
  }
  return Number(value);
}

/**
 * Database-level access for the cboard database, run as its owner (cboard_migrator). Idempotent;
 * migrate.js applies it before migrating so the grants heal even if sql/01c ran without effect.
 */
export const DATABASE_GRANTS_SQL = `
DO $grants$
BEGIN
  EXECUTE format('REVOKE ALL ON DATABASE %I FROM PUBLIC', current_database());
  EXECUTE format('GRANT CONNECT ON DATABASE %I TO cboard_runtime', current_database());
END
$grants$`;

/**
 * SELECT-only access for cboard_readonly (sql/01a), run as the owner after every migration so new
 * tables are covered. Does nothing where the role does not exist (local and test databases).
 * access_tokens (token hashes) stays unreadable.
 */
export const READONLY_GRANTS_SQL = `
DO $readonly$
BEGIN
  IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'cboard_readonly') THEN
    EXECUTE format('GRANT CONNECT ON DATABASE %I TO cboard_readonly', current_database());
    GRANT USAGE ON SCHEMA public TO cboard_readonly;
    GRANT SELECT ON ALL TABLES IN SCHEMA public TO cboard_readonly;
    IF to_regclass('public.access_tokens') IS NOT NULL THEN
      REVOKE ALL ON TABLE public.access_tokens FROM cboard_readonly;
    END IF;
  END IF;
END
$readonly$`;

const sqlDir = new URL("./sql/", import.meta.url);
export const rolesSqlTemplate = () =>
  readFileSync(new URL("01-roles-and-database.sql", sqlDir), "utf8");
export const lockdownSql = () => readFileSync(new URL("02-lockdown.sql", sqlDir), "utf8");

/**
 * Builds a Supavisor session-mode URL (user `<role>.<project-ref>`) that verifies the server
 * certificate against `caPath`. The password is percent-encoded by the URL class.
 */
export function buildPoolerUrl({
  role,
  password,
  projectRef,
  host,
  port = 5432,
  database = "cboard",
  caPath,
}) {
  for (const [name, value] of Object.entries({ role, password, projectRef, host, caPath })) {
    if (!value) throw new Error(`${name} is required`);
  }
  if (!/^[a-z0-9]{10,40}$/.test(projectRef)) throw new Error("projectRef looks wrong");
  if (!/^[a-z0-9.-]+\.pooler\.supabase\.com$/.test(host)) {
    throw new Error("host must be an aws-<n>-<region>.pooler.supabase.com pooler host");
  }
  const url = new URL(`postgres://${host}:${port}/${database}`);
  url.username = `${role}.${projectRef}`;
  url.password = password;
  url.searchParams.set("sslmode", "verify-full");
  url.searchParams.set("sslrootcert", caPath);
  return assertTlsUrl(url.toString());
}

/** The pooler settings shared by every role's URL, validated from the environment. */
function poolerSettings(env, extra = []) {
  const missing = [
    "SUPABASE_PROJECT_REF",
    "SUPABASE_POOLER_HOST",
    "SUPABASE_CA_CERT",
    ...extra,
  ].filter((name) => !env[name]);
  if (missing.length > 0) {
    throw new Error(`missing environment variable(s): ${missing.join(", ")}`);
  }
  const caPath = env["SUPABASE_CA_CERT"];
  if (!existsSync(caPath)) {
    throw new Error("SUPABASE_CA_CERT must name the downloaded Supabase root CA file");
  }
  return {
    projectRef: env["SUPABASE_PROJECT_REF"],
    host: env["SUPABASE_POOLER_HOST"],
    port: parsePort(env["SUPABASE_POOLER_PORT"]),
    caPath,
  };
}

/** CI: the migrator URL from the environment only (SUPABASE_MIGRATOR_PASSWORD), no .local/ files. */
export function buildCiMigratorUrl(env) {
  const common = poolerSettings(env, ["SUPABASE_MIGRATOR_PASSWORD"]);
  return buildPoolerUrl({
    ...common,
    role: "cboard_migrator",
    password: env["SUPABASE_MIGRATOR_PASSWORD"],
  });
}

/**
 * Migrates the cboard database as its owner, reapplies the Data API lockdown and fails on any
 * grant-check finding (warnings included). `migrate` is packages/postgres's migrate().
 */
export async function runSupabaseMigration(pool, migrate) {
  // Self-healing: database-level grants must be applied by the owner (this login), and a
  // creator with INHERIT FALSE cannot do it from sql/01c.
  await pool.query(DATABASE_GRANTS_SQL);
  const result = await migrate(pool);
  await pool.query(lockdownSql());
  await pool.query(READONLY_GRANTS_SQL);
  const findings = await findGrantViolations(pool);
  if (findings.length > 0) {
    throw new Error(`grant check failed in the cboard database:\n${formatViolations(findings)}`);
  }
  return result;
}

/** Migrator and runtime URLs from the secrets file and SUPABASE_* environment variables. */
export function buildUrls(env, secrets) {
  const common = poolerSettings(env);
  return {
    migrator: buildPoolerUrl({
      ...common,
      role: "cboard_migrator",
      password: secrets.migrator.password,
    }),
    runtime: buildPoolerUrl({
      ...common,
      role: "cboard_runtime",
      password: secrets.runtime.password,
    }),
    ...(secrets.readonly?.password
      ? {
          readonly: buildPoolerUrl({
            ...common,
            role: "cboard_readonly",
            password: secrets.readonly.password,
          }),
        }
      : {}),
  };
}

/** Throws unless the URL demands certificate verification against an explicit root CA. */
export function assertTlsUrl(value) {
  let url;
  try {
    url = new URL(value);
  } catch {
    throw new Error("database URL is not a valid URL");
  }
  if (url.protocol !== "postgres:" && url.protocol !== "postgresql:") {
    throw new Error("database URL must use the postgres:// scheme");
  }
  if (url.searchParams.get("sslmode") !== "verify-full") {
    throw new Error("refusing database URL without sslmode=verify-full (TLS is required)");
  }
  if (!url.searchParams.get("sslrootcert")) {
    throw new Error("refusing database URL without sslrootcert (CA verification is required)");
  }
  return value;
}

/** The URL with its password replaced, safe for logs and error messages. */
export function maskUrl(value) {
  try {
    const url = new URL(value);
    if (url.password) url.password = "***";
    return url.toString();
  } catch {
    return "<unparseable database URL>";
  }
}

/** Splits SQL at `-- @part <name>` markers into { name: body } (text before the first is dropped). */
export function splitParts(sql) {
  const parts = {};
  for (const chunk of sql.split(/^-- @part /m).slice(1)) {
    const newline = chunk.indexOf("\n");
    parts[chunk.slice(0, newline).trim()] = `${chunk.slice(newline + 1).trim()}\n`;
  }
  return parts;
}

/** Fills the verifier placeholders; only well-formed SCRAM verifiers are ever interpolated. */
export function renderRolesSql(template, { migratorVerifier, runtimeVerifier, readonlyVerifier }) {
  for (const verifier of [migratorVerifier, runtimeVerifier, readonlyVerifier]) {
    if (!isScramVerifier(verifier)) throw new Error("expected a SCRAM-SHA-256 verifier");
  }
  return template
    .replaceAll("{{MIGRATOR_VERIFIER}}", migratorVerifier)
    .replaceAll("{{RUNTIME_VERIFIER}}", runtimeVerifier)
    .replaceAll("{{READONLY_VERIFIER}}", readonlyVerifier);
}

const ROLE_LIST = API_ROLES.map((role) => `'${role}'`).join(",");

/**
 * One row per finding in schema public: kind, object, grantee, privilege, severity.
 * FATAL: grants on existing objects (to the API roles, or to PUBLIC on relations and columns),
 * PUBLIC EXECUTE on non-extension functions (extension members ship their own grants), schema
 * privileges (API roles; CREATE for PUBLIC), and default ACLs (any object type, to the API roles;
 * function EXECUTE to PUBLIC) owned by a role the caller can act for.
 * WARNING: the same default ACLs owned by a role the caller cannot act for (on Supabase,
 * supabase_admin): they only affect objects that role creates and the caller cannot clear them.
 */
export const GRANT_CHECK_SQL = `
WITH api(oid, name) AS (
  SELECT oid, rolname FROM pg_roles WHERE rolname IN (${ROLE_LIST})
), pub AS (SELECT oid FROM pg_namespace WHERE nspname = 'public'),
findings(kind, object, grantee, privilege, severity) AS (
SELECT 'relation', c.oid::regclass::text, coalesce(g.name, 'PUBLIC'), a.privilege_type, 'FATAL'
  FROM pg_class c, aclexplode(c.relacl) a LEFT JOIN api g ON g.oid = a.grantee
 WHERE c.relnamespace = (SELECT oid FROM pub) AND c.relkind IN ('r','p','v','m','f','S')
   AND (g.oid IS NOT NULL OR a.grantee = 0)
UNION ALL
SELECT 'column', c.oid::regclass::text || '.' || t.attname, coalesce(g.name, 'PUBLIC'), a.privilege_type, 'FATAL'
  FROM pg_attribute t JOIN pg_class c ON c.oid = t.attrelid, aclexplode(t.attacl) a LEFT JOIN api g ON g.oid = a.grantee
 WHERE c.relnamespace = (SELECT oid FROM pub) AND NOT t.attisdropped
   AND (g.oid IS NOT NULL OR a.grantee = 0)
UNION ALL
SELECT 'function', p.oid::regprocedure::text, g.name, a.privilege_type, 'FATAL'
  FROM pg_proc p, aclexplode(p.proacl) a JOIN api g ON g.oid = a.grantee
 WHERE p.pronamespace = (SELECT oid FROM pub)
UNION ALL
SELECT 'function', p.oid::regprocedure::text, 'PUBLIC', 'EXECUTE', 'FATAL'
  FROM pg_proc p
 WHERE p.pronamespace = (SELECT oid FROM pub)
   AND (p.proacl IS NULL OR EXISTS (SELECT 1 FROM aclexplode(p.proacl) a
                                     WHERE a.grantee = 0 AND a.privilege_type = 'EXECUTE'))
   AND NOT EXISTS (SELECT 1 FROM pg_depend d
                    WHERE d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'e')
UNION ALL
SELECT 'schema', 'public', coalesce(g.name, 'PUBLIC'), a.privilege_type, 'FATAL'
  FROM pg_namespace n, aclexplode(n.nspacl) a LEFT JOIN api g ON g.oid = a.grantee
 WHERE n.nspname = 'public'
   AND (g.oid IS NOT NULL OR (a.grantee = 0 AND a.privilege_type = 'CREATE'))
UNION ALL
SELECT 'default_acl', 'owner=' || d.defaclrole::regrole::text || ' type=' || d.defaclobjtype::text
       || CASE WHEN d.defaclnamespace = 0 THEN ' (global)' ELSE ' (schema public)' END,
       coalesce(g.name, 'PUBLIC'), a.privilege_type,
       CASE WHEN pg_has_role(current_user, d.defaclrole, 'MEMBER') THEN 'FATAL' ELSE 'WARNING' END
  FROM pg_default_acl d, aclexplode(d.defaclacl) a LEFT JOIN api g ON g.oid = a.grantee
 WHERE (d.defaclnamespace = 0 OR d.defaclnamespace = (SELECT oid FROM pub))
   AND (g.oid IS NOT NULL OR (a.grantee = 0 AND d.defaclobjtype = 'f' AND a.privilege_type = 'EXECUTE'))
UNION ALL
SELECT 'database', db.datname::text, coalesce(g.name, 'PUBLIC'), a.privilege_type,
       CASE WHEN pg_has_role(current_user, db.datdba, 'MEMBER') THEN 'FATAL' ELSE 'WARNING' END
  FROM pg_database db, aclexplode(db.datacl) a LEFT JOIN api g ON g.oid = a.grantee
 WHERE db.datname = current_database() AND (g.oid IS NOT NULL OR a.grantee = 0)
UNION ALL
SELECT 'database', db.datname::text, 'PUBLIC', 'CONNECT,TEMPORARY (NULL acl = default)',
       CASE WHEN pg_has_role(current_user, db.datdba, 'MEMBER') THEN 'FATAL' ELSE 'WARNING' END
  FROM pg_database db WHERE db.datname = current_database() AND db.datacl IS NULL
)
SELECT kind, object, grantee, privilege, severity FROM findings ORDER BY severity, kind, object, grantee, privilege`;

/** @param {{ query(sql: string): Promise<{ rows: object[] }> }} client */
export async function findGrantViolations(client) {
  return (await client.query(GRANT_CHECK_SQL)).rows;
}

/** FATAL rows, plus WARNING rows when `strict`. */
export function failures(rows, strict = false) {
  return rows.filter((r) => r.severity === "FATAL" || strict);
}

export function formatViolations(rows) {
  return rows
    .map((r) => `  [${r.severity}] ${r.kind}: ${r.object} grants ${r.privilege} to ${r.grantee}`)
    .join("\n");
}
