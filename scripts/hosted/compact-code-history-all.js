// Scheduled compaction of imported code history for every eligible project (ADR 0003), run
// as the migration owner right after the weekly backup. One source of eligibility: the
// read-only dryRunReport. Never prints row content or the database URL.
import { dryRunReport } from "./compact-code-history-lib.js";

/** Tables whose dead space the compaction leaves behind. Plain VACUUM only: no exclusive lock. */
export const VACUUM_TABLES = [
  "graph_nodes",
  "graph_edges",
  "graph_node_provenance",
  "graph_edge_provenance",
];

// Not archived (013: read-only, and cboard_compact_code_history refuses them). Deleted projects
// no longer have a row. The owner is the earliest-created active owner, then lowest user id, so
// the choice is stable.
const PROJECTS_SQL = `SELECT id FROM projects WHERE archived_at IS NULL ORDER BY id`;
const ARCHIVED_SQL = `SELECT count(*)::int AS n FROM projects WHERE archived_at IS NOT NULL`;
const OWNER_SQL = `SELECT m.user_id FROM project_members m JOIN users u ON u.id = m.user_id
  WHERE m.project_id = $1 AND m.role = 'owner' AND m.removed_at IS NULL
  ORDER BY u.created_at, m.user_id LIMIT 1`;
const SIZE_SQL = `SELECT pg_database_size(current_database())::bigint AS bytes`;

const message = (error) => (error instanceof Error ? error.message : String(error));

async function withClient(pool, fn) {
  const client = await pool.connect();
  try {
    return await fn(client);
  } finally {
    client.release();
  }
}

/**
 * @param {import("pg").Pool} pool the migration owner's pool
 * @param {{ dryRun?: boolean, statementTimeoutMs?: number, lockTimeoutMs?: number, projectIds?: string[] }} [options]
 *   projectIds (tests) limits the run to those projects; the weekly job passes none.
 *   dryRun uses only the read-only report: no function call (so no receipt) and no VACUUM.
 *   Returns a data-free summary; `failed` counts projects (and the VACUUM) that errored.
 */
export async function compactAll(
  pool,
  { dryRun = false, statementTimeoutMs = 600000, lockTimeoutMs = 30000, projectIds } = {},
) {
  for (const v of [statementTimeoutMs, lockTimeoutMs])
    if (!Number.isInteger(v) || v < 0) throw new Error("timeouts must be non-negative integers");
  const size = async () => Number((await pool.query(SIZE_SQL)).rows[0].bytes);
  const databaseBytesBefore = await size();
  const ids = (await pool.query(PROJECTS_SQL)).rows
    .map((r) => r.id)
    .filter((id) => !projectIds || projectIds.includes(id));
  const archivedSkipped = (await pool.query(ARCHIVED_SQL)).rows[0].n;

  const report = await withClient(pool, (c) => dryRunReport(c, ids, { statementTimeoutMs }));
  const projects = [];
  for (const p of report.projects) {
    const { nodeRevisions, edgeRevisions } = p.totals;
    if (nodeRevisions + edgeRevisions === 0) continue;
    const entry = { projectId: p.projectId, ownerId: null, status: "pending" };
    projects.push(entry);
    const owner = (await pool.query(OWNER_SQL, [p.projectId])).rows[0]?.user_id;
    if (!owner) {
      entry.status = "skipped_no_owner";
      continue;
    }
    entry.ownerId = owner;
    if (dryRun) {
      entry.status = "would_compact";
      entry.counts = { nodeRevisions, edgeRevisions };
      continue;
    }
    try {
      entry.counts = await withClient(pool, async (c) => {
        await c.query("BEGIN");
        try {
          await c.query(`SET LOCAL lock_timeout = ${String(lockTimeoutMs)}`);
          await c.query(`SET LOCAL statement_timeout = ${String(statementTimeoutMs)}`);
          const r = (
            await c.query("SELECT cboard_compact_code_history($1::uuid, $2::uuid, false) AS r", [
              owner,
              p.projectId,
            ])
          ).rows[0].r;
          await c.query("COMMIT");
          return r;
        } catch (error) {
          await c.query("ROLLBACK");
          throw error;
        }
      });
      entry.status = "compacted";
    } catch (error) {
      entry.status = "failed";
      entry.error = message(error);
    }
  }

  let vacuum = "skipped";
  if (!dryRun) {
    try {
      await withClient(pool, async (c) => {
        await c.query(`SET statement_timeout = ${String(statementTimeoutMs)}`);
        for (const table of VACUUM_TABLES) await c.query(`VACUUM (ANALYZE) ${table}`);
      });
      vacuum = "done";
    } catch (error) {
      vacuum = `failed: ${message(error)}`;
    }
  }
  const databaseBytesAfter = await size();
  const failed =
    projects.filter((e) => e.status === "failed").length + (vacuum.startsWith("failed") ? 1 : 0);
  return {
    ruleVersion: report.ruleVersion,
    dryRun,
    archivedSkipped,
    projects,
    vacuum,
    databaseBytesBefore,
    databaseBytesAfter,
    failed,
  };
}
