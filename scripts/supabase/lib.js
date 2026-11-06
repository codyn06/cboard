/* global URL */
// Shared helpers for the Supabase setup scripts: TLS-only pooler URLs, password masking, SQL
// templating and the Data API grant check. No network access and no secrets are logged here.
import { existsSync, readFileSync } from "node:fs";
import { isScramVerifier } from "./scram.js";

export const API_ROLES = ["anon", "authenticated", "service_role"];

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

/** Migrator and runtime URLs from the secrets file and SUPABASE_* environment variables. */
export function buildUrls(env, secrets) {
  const caPath = env["SUPABASE_CA_CERT"];
  const common = {
    projectRef: env["SUPABASE_PROJECT_REF"],
    host: env["SUPABASE_POOLER_HOST"],
    port: env["SUPABASE_POOLER_PORT"] ?? 5432,
    caPath,
  };
  if (!caPath || !existsSync(caPath)) {
    throw new Error("SUPABASE_CA_CERT must name the downloaded Supabase root CA file");
  }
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

/** Fills the verifier placeholders; only well-formed SCRAM verifiers are ever interpolated. */
export function renderRolesSql(template, { migratorVerifier, runtimeVerifier }) {
  for (const verifier of [migratorVerifier, runtimeVerifier]) {
    if (!isScramVerifier(verifier)) throw new Error("expected a SCRAM-SHA-256 verifier");
  }
  return template
    .replaceAll("{{MIGRATOR_VERIFIER}}", migratorVerifier)
    .replaceAll("{{RUNTIME_VERIFIER}}", runtimeVerifier);
}

/**
 * One row per offending grant in schema public. Extension-owned functions are exempt from the
 * PUBLIC EXECUTE rule (they ship with their own grants).
 */
export const GRANT_CHECK_SQL = `
WITH api(oid, name) AS (
  SELECT oid, rolname FROM pg_roles WHERE rolname IN ('anon','authenticated','service_role')
), pub AS (SELECT oid FROM pg_namespace WHERE nspname = 'public')
SELECT 'relation' AS kind, c.oid::regclass::text AS object, g.name AS grantee, a.privilege_type AS privilege
  FROM pg_class c, aclexplode(c.relacl) a JOIN api g ON g.oid = a.grantee
 WHERE c.relnamespace = (SELECT oid FROM pub) AND c.relkind IN ('r','p','v','m','f','S')
UNION ALL
SELECT 'column', c.oid::regclass::text || '.' || t.attname, g.name, a.privilege_type
  FROM pg_attribute t JOIN pg_class c ON c.oid = t.attrelid, aclexplode(t.attacl) a JOIN api g ON g.oid = a.grantee
 WHERE c.relnamespace = (SELECT oid FROM pub) AND NOT t.attisdropped
UNION ALL
SELECT 'function', p.oid::regprocedure::text, g.name, a.privilege_type
  FROM pg_proc p, aclexplode(p.proacl) a JOIN api g ON g.oid = a.grantee
 WHERE p.pronamespace = (SELECT oid FROM pub)
UNION ALL
SELECT 'function', p.oid::regprocedure::text, 'PUBLIC', 'EXECUTE'
  FROM pg_proc p
 WHERE p.pronamespace = (SELECT oid FROM pub)
   AND (p.proacl IS NULL OR EXISTS (SELECT 1 FROM aclexplode(p.proacl) a
                                     WHERE a.grantee = 0 AND a.privilege_type = 'EXECUTE'))
   AND NOT EXISTS (SELECT 1 FROM pg_depend d
                    WHERE d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'e')
UNION ALL
SELECT 'schema', 'public', g.name, a.privilege_type
  FROM pg_namespace n, aclexplode(n.nspacl) a JOIN api g ON g.oid = a.grantee
 WHERE n.nspname = 'public'
UNION ALL
SELECT 'default_acl', 'owner=' || d.defaclrole::regrole::text || ' type=' || d.defaclobjtype::text
       || CASE WHEN d.defaclnamespace = 0 THEN ' (global)' ELSE ' (schema public)' END,
       coalesce(g.name, 'PUBLIC'), a.privilege_type
  FROM pg_default_acl d, aclexplode(d.defaclacl) a LEFT JOIN api g ON g.oid = a.grantee
 WHERE (d.defaclnamespace = 0 OR d.defaclnamespace = (SELECT oid FROM pub))
   AND (g.oid IS NOT NULL OR (a.grantee = 0 AND d.defaclobjtype = 'f' AND a.privilege_type = 'EXECUTE'))
ORDER BY 1, 2, 3, 4`;

/** @param {{ query(sql: string): Promise<{ rows: object[] }> }} client */
export async function findGrantViolations(client) {
  return (await client.query(GRANT_CHECK_SQL)).rows;
}

export function formatViolations(rows) {
  return rows
    .map((r) => `  ${r.kind}: ${r.object} grants ${r.privilege} to ${r.grantee}`)
    .join("\n");
}
