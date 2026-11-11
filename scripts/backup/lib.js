/* global URL, process */
// Backup helpers (#31): a consistent pg_dump of the cboard database plus a data-free manifest
// (row counts, latest migration), and a restore that collects the same manifest to compare.
// Connection details reach pg_dump/pg_restore as PG* environment variables, never as arguments.
import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import path from "node:path";
import { promisify } from "node:util";
import pg from "pg";

const run = promisify(execFile);
const WINDOWS_DEFAULT_BIN = "C:\\Program Files\\PostgreSQL\\17\\bin";

/** A PostgreSQL client program from CBOARD_PG_BIN, the standard Windows install, or PATH. */
export function pgBinary(name) {
  const exe = process.platform === "win32" ? `${name}.exe` : name;
  const bin =
    process.env["CBOARD_PG_BIN"] ||
    (process.platform === "win32" && existsSync(WINDOWS_DEFAULT_BIN) ? WINDOWS_DEFAULT_BIN : "");
  return bin ? path.join(bin, exe) : exe;
}

/** libpq environment for `url`: host, port, user, password, database and TLS settings. */
export function pgEnvFromUrl(url) {
  const parsed = new URL(url);
  const env = {
    PGHOST: parsed.hostname,
    PGPORT: parsed.port || "5432",
    PGUSER: decodeURIComponent(parsed.username),
  };
  if (parsed.password) env.PGPASSWORD = decodeURIComponent(parsed.password);
  env.PGDATABASE = decodeURIComponent(parsed.pathname.replace(/^\//, ""));
  const sslmode = parsed.searchParams.get("sslmode");
  const sslrootcert = parsed.searchParams.get("sslrootcert");
  if (sslmode) env.PGSSLMODE = sslmode;
  if (sslrootcert) env.PGSSLROOTCERT = sslrootcert;
  return env;
}

/** The age X25519 public key that backups are encrypted to (a repository variable). */
export function parseAgeRecipient(value) {
  const recipient = (value ?? "").trim();
  if (!recipient) throw new Error("BACKUP_AGE_RECIPIENT is not set");
  if (!/^age1[02-9ac-hj-np-z]{58}$/.test(recipient)) {
    throw new Error("BACKUP_AGE_RECIPIENT must be an age public key (age1...)");
  }
  return recipient;
}

/** Runs a PostgreSQL client program against `url`; failures carry its stderr, not the URL. */
async function runPg(name, args, url) {
  // Inherited PG* variables must not redirect the connection.
  const base = Object.fromEntries(
    Object.entries(process.env).filter(([key]) => !key.startsWith("PG")),
  );
  try {
    return await run(pgBinary(name), args, {
      env: { ...base, ...pgEnvFromUrl(url) },
      maxBuffer: 16 * 1024 * 1024,
      windowsHide: true,
    });
  } catch (error) {
    const detail = String(error?.stderr || error?.message || "unknown error").trim();
    throw new Error(`${name} failed: ${detail.split("\n").slice(-5).join(" | ")}`, {
      cause: error,
    });
  }
}

/** `pg_dump --version` text, for the manifest. */
export async function pgDumpVersion() {
  const { stdout } = await run(pgBinary("pg_dump"), ["--version"], { windowsHide: true });
  return stdout.trim();
}

/**
 * Data-free summary of the connected database: server version, exact row counts per table in
 * `public`, and the migration history. Run it in the dump's snapshot so the counts match.
 */
export async function collectManifest(client) {
  const version = await client.query("SHOW server_version");
  const { rows: tables } = await client.query(
    `SELECT c.relname AS name FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
      WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p') ORDER BY c.relname`,
  );
  const counts = {};
  for (const { name } of tables) {
    const quoted = `"${String(name).replaceAll('"', '""')}"`;
    const { rows } = await client.query(`SELECT count(*)::bigint AS n FROM public.${quoted}`);
    counts[name] = Number(rows[0].n);
  }
  let latestMigration = null;
  let migrationCount = 0;
  if ("schema_migrations" in counts) {
    const { rows } = await client.query(
      "SELECT max(name) AS latest, count(*)::int AS n FROM public.schema_migrations",
    );
    latestMigration = rows[0].latest;
    migrationCount = rows[0].n;
  }
  return {
    serverVersion: String(version.rows[0].server_version),
    latestMigration,
    migrationCount,
    tables: counts,
  };
}

/** Differences between the manifest recorded at dump time and one collected after restore. */
export function compareManifest(expected, actual) {
  const problems = [];
  for (const key of ["latestMigration", "migrationCount"]) {
    if (expected[key] !== actual[key]) {
      problems.push(`${key}: expected ${expected[key]}, got ${actual[key]}`);
    }
  }
  const names = [...new Set([...Object.keys(expected.tables), ...Object.keys(actual.tables)])];
  for (const name of names.sort()) {
    const want = expected.tables[name];
    const got = actual.tables[name];
    if (got === undefined) problems.push(`table ${name}: missing after restore`);
    else if (want === undefined) problems.push(`table ${name}: not in the backup`);
    else if (want !== got) problems.push(`table ${name}: expected ${want} rows, got ${got}`);
  }
  return problems;
}

/**
 * Dumps `url` (custom format) to `file` and returns the manifest, both from one exported
 * REPEATABLE READ snapshot, so the counts describe exactly what the dump contains.
 */
export async function dumpWithManifest({ url, file }) {
  const client = new pg.Client({ connectionString: url });
  await client.connect();
  try {
    await client.query("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY");
    const { rows } = await client.query("SELECT pg_export_snapshot() AS snapshot");
    const manifest = await collectManifest(client);
    await runPg(
      "pg_dump",
      ["--format=custom", "--no-password", `--snapshot=${rows[0].snapshot}`, `--file=${file}`],
      url,
    );
    await client.query("COMMIT");
    return manifest;
  } finally {
    await client.end().catch(() => undefined);
  }
}

/**
 * Creates `database` (owned by cboard_migrator) through `adminUrl`, restores `file` into it
 * with owners and grants, and returns its manifest. `standInRoles` are created NOLOGIN first
 * when missing, for grants in the dump that name roles outside cboard (e.g. Supabase's).
 * `afterRestore(client)` runs on the restored database once the manifest is collected.
 */
export async function restoreAndCollect({
  adminUrl,
  database,
  file,
  standInRoles = [],
  afterRestore,
}) {
  for (const name of [database, ...standInRoles]) {
    if (!/^[a-z_][a-z0-9_]{0,62}$/.test(name)) throw new Error(`unsafe identifier: ${name}`);
  }
  const admin = new pg.Client({ connectionString: adminUrl });
  await admin.connect();
  try {
    for (const role of standInRoles) {
      const { rowCount } = await admin.query("SELECT 1 FROM pg_roles WHERE rolname = $1", [role]);
      if (!rowCount) await admin.query(`CREATE ROLE ${role} NOLOGIN`);
    }
    await admin.query(`CREATE DATABASE ${database} OWNER cboard_migrator`);
  } finally {
    await admin.end().catch(() => undefined);
  }
  const target = new URL(adminUrl);
  target.pathname = `/${database}`;
  await runPg(
    "pg_restore",
    ["--exit-on-error", "--no-password", `--dbname=${database}`, file],
    target.toString(),
  );
  const client = new pg.Client({ connectionString: target.toString() });
  await client.connect();
  try {
    const manifest = await collectManifest(client);
    // Runs after the manifest, so it may change data without affecting the comparison.
    if (afterRestore) await afterRestore(client);
    return manifest;
  } finally {
    await client.end().catch(() => undefined);
  }
}

/**
 * After a restore into a new Supabase project every user has a new Supabase `sub`, and
 * cboard_sign_in refuses an email whose user already has a 'supabase' identity. Deleting those
 * identities (one transaction; users, memberships and data stay) lets each user's next sign-in
 * link the new sub. Returns the number of identities deleted. Needs a single connection (Client).
 */
export async function relinkIdentities(client) {
  await client.query("BEGIN");
  try {
    const { rowCount } = await client.query(
      "DELETE FROM auth_identities WHERE provider = 'supabase'",
    );
    await client.query("COMMIT");
    return rowCount ?? 0;
  } catch (error) {
    await client.query("ROLLBACK").catch(() => undefined);
    throw error;
  }
}

/**
 * Restore-drill check: relinks, then signs in with a fresh sub for one existing user's email and
 * expects that user's existing id. status is "pass", "fail" or "skipped" (no users with a Supabase identity).
 */
export async function verifyRelink(client) {
  const { rows } = await client.query(
    `SELECT u.id, u.email FROM auth_identities i JOIN users u ON u.id = i.user_id
      WHERE i.provider = 'supabase' ORDER BY u.created_at, u.id LIMIT 1`,
  );
  const cleared = await relinkIdentities(client);
  const user = rows[0];
  if (!user) return { status: "skipped", cleared };
  const { rows: result } = await client.query(
    "SELECT cboard_sign_in('supabase', gen_random_uuid()::text, $1, gen_random_uuid()) AS id",
    [user.email],
  );
  return { status: result[0]?.id === user.id ? "pass" : "fail", cleared };
}
