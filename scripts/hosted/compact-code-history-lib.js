// Read-only dry-run report for code history compaction (ADR 0003, rule version 1). Plain SELECTs
// only, so a read-only database role can run it. The classification mirrors
// cboard_compact_code_history in migrations 017/018; tests/integration/code-history-compaction.test.ts
// asserts that the two give the same counts and the same ambiguity reasons. Result sets are
// aggregates (grouped counts).

const KNOWN = `^code:[0-9a-f]{32}$`;

/**
 * One statement; every CTE is computed once (MATERIALIZED) and each revision is classified in a
 * single pass: a null reason is a candidate, any other reason is the ownership ambiguity that keeps
 * it. Provenance is aggregated once per revision instead of per row. $1 is a uuid[] of project ids.
 */
export const REPORT_SQL = `
WITH
ns AS MATERIALIZED (
  SELECT DISTINCT n.project_id, n.namespace FROM graph_node_heads h
   JOIN graph_nodes n ON n.project_id = h.project_id AND n.id = h.id AND n.revision = h.revision
   JOIN graph_node_types t ON t.type = n.type AND t.layer = 'project_context'
  WHERE h.project_id = ANY($1::uuid[]) AND n.type = 'repository' AND n.namespace ~ '${KNOWN}'),
owned AS MATERIALIZED (
  SELECT n.project_id, n.id, n.namespace, n.client_key, n.type, n.lifecycle, h.revision AS head_revision
  FROM graph_node_heads h
   JOIN graph_nodes n ON n.project_id = h.project_id AND n.id = h.id AND n.revision = h.revision
   JOIN graph_node_types t ON t.type = n.type AND t.layer = 'project_context'
   JOIN ns ON ns.project_id = n.project_id AND ns.namespace = n.namespace
   JOIN graph_identities i ON i.project_id = n.project_id AND i.id = n.id
    AND i.namespace = n.namespace AND i.client_key = n.client_key
  WHERE h.project_id = ANY($1::uuid[]) AND n.client_key IS NOT NULL),
npa AS MATERIALIZED (
  SELECT project_id, id, revision, count(*)::int AS prov,
   (count(*) FILTER (WHERE locator ->> 'kind' IS DISTINCT FROM 'repo'))::int AS prov_other,
   sum(pg_column_size(p.*))::bigint AS prov_bytes
  FROM graph_node_provenance p WHERE project_id = ANY($1::uuid[]) GROUP BY 1, 2, 3),
epa AS MATERIALIZED (
  SELECT project_id, id, revision, count(*)::int AS prov,
   (count(*) FILTER (WHERE locator ->> 'kind' IS DISTINCT FROM 'repo'))::int AS prov_other,
   sum(pg_column_size(p.*))::bigint AS prov_bytes
  FROM graph_edge_provenance p WHERE project_id = ANY($1::uuid[]) GROUP BY 1, 2, 3),
ncl AS MATERIALIZED (
  SELECT n.project_id, n.id, n.revision, n.type, n.namespace, n.client_key, n.lifecycle,
   n.contribution_id, t.layer, pg_column_size(n.*)::bigint AS row_bytes,
   coalesce(pa.prov, 0) AS prov, coalesce(pa.prov_bytes, 0) AS prov_bytes,
   CASE WHEN n.namespace !~ '${KNOWN}' THEN 'namespace_not_code_sync'
        WHEN ns.namespace IS NULL THEN 'namespace_without_repository_head'
        WHEN n.client_key IS NULL THEN 'no_client_key'
        WHEN o.id IS NULL THEN 'identity_unconfirmed_or_head_unowned'
        WHEN pa.prov IS NULL THEN 'no_provenance'
        WHEN pa.prov_other > 0 THEN 'non_repo_provenance'
        WHEN n.namespace <> o.namespace OR n.type <> o.type OR n.client_key <> o.client_key
          THEN 'head_mismatch'
        END AS reason
  FROM graph_nodes n
   JOIN graph_node_heads h ON h.project_id = n.project_id AND h.id = n.id AND h.revision <> n.revision
   JOIN graph_node_types t ON t.type = n.type
   LEFT JOIN ns ON ns.project_id = n.project_id AND ns.namespace = n.namespace
   LEFT JOIN owned o ON o.project_id = n.project_id AND o.id = n.id
   LEFT JOIN npa pa ON pa.project_id = n.project_id AND pa.id = n.id AND pa.revision = n.revision
  WHERE n.project_id = ANY($1::uuid[])),
ecl AS MATERIALIZED (
  SELECT x.*,
   CASE WHEN x.ctx IS NULL THEN 'no_context_namespace (not code context)'
        WHEN ns.namespace IS NULL THEN 'context_namespace_unknown'
        WHEN o1.namespace IS DISTINCT FROM x.ctx OR o2.namespace IS DISTINCT FROM x.ctx
          THEN 'endpoint_not_owned'
        WHEN pa.prov IS NULL THEN 'no_provenance'
        WHEN pa.prov_other > 0 THEN 'non_repo_provenance'
        END AS reason,
   coalesce(pa.prov, 0) AS prov, coalesce(pa.prov_bytes, 0) AS prov_bytes
  FROM (SELECT e.project_id, e.id, e.revision, e.type, e.lifecycle, e.from_id, e.to_id,
         e.contribution_id, e.properties ->> 'contextNamespace' AS ctx,
         pg_column_size(e.*)::bigint AS row_bytes
        FROM graph_edges e
         JOIN graph_edge_heads h ON h.project_id = e.project_id AND h.id = e.id AND h.revision <> e.revision
        WHERE e.project_id = ANY($1::uuid[])) x
   LEFT JOIN ns ON ns.project_id = x.project_id AND ns.namespace = x.ctx
   LEFT JOIN owned o1 ON o1.project_id = x.project_id AND o1.id = x.from_id
   LEFT JOIN owned o2 ON o2.project_id = x.project_id AND o2.id = x.to_id
   LEFT JOIN epa pa ON pa.project_id = x.project_id AND pa.id = x.id AND pa.revision = x.revision)
SELECT
 (SELECT coalesce(jsonb_agg(to_jsonb(s) ORDER BY s.project_id, s.namespace, s.type, s.lifecycle), '[]')
   FROM (SELECT project_id, namespace, type, lifecycle, count(*)::int AS revisions,
          sum(prov)::int AS provenance_rows, sum(row_bytes + prov_bytes)::bigint AS estimated_bytes
         FROM ncl WHERE reason IS NULL GROUP BY 1, 2, 3, 4) s) AS nodes,
 (SELECT coalesce(jsonb_agg(to_jsonb(s) ORDER BY s.project_id, s.namespace, s.type, s.lifecycle), '[]')
   FROM (SELECT project_id, ctx AS namespace, type, lifecycle, count(*)::int AS revisions,
          sum(prov)::int AS provenance_rows, sum(row_bytes + prov_bytes)::bigint AS estimated_bytes
         FROM ecl WHERE reason IS NULL GROUP BY 1, 2, 3, 4) s) AS edges,
 (SELECT coalesce(jsonb_agg(to_jsonb(s) ORDER BY s.project_id, s.kind, s.lifecycle), '[]')
   FROM (SELECT project_id, 'node' AS kind, lifecycle, count(*)::int AS heads
          FROM owned GROUP BY 1, 2, 3
         UNION ALL
         SELECT e.project_id, 'edge', e.lifecycle, count(*)::int
          FROM graph_edge_heads h
           JOIN graph_edges e ON e.project_id = h.project_id AND e.id = h.id AND e.revision = h.revision
           JOIN ns ON ns.project_id = e.project_id AND ns.namespace = e.properties ->> 'contextNamespace'
          WHERE e.project_id = ANY($1::uuid[]) GROUP BY 1, 2, 3) s) AS heads,
 (SELECT coalesce(jsonb_agg(to_jsonb(s) ORDER BY s.project_id, s.reason), '[]')
   FROM (SELECT project_id, reason, count(*)::int AS revisions FROM ncl
         WHERE reason IS NOT NULL AND layer = 'project_context' GROUP BY 1, 2) s) AS node_ambiguities,
 (SELECT coalesce(jsonb_agg(to_jsonb(s) ORDER BY s.project_id, s.reason), '[]')
   FROM (SELECT project_id, reason, count(*)::int AS revisions FROM ecl
         WHERE reason IS NOT NULL GROUP BY 1, 2) s) AS edge_ambiguities,
 -- Every count here must be 0 (rows that compaction would break).
 jsonb_build_object(
  'candidate_selected_by_head',
   (SELECT count(*) FROM ncl c WHERE c.reason IS NULL AND EXISTS (SELECT 1 FROM graph_node_heads h
      WHERE h.project_id = c.project_id AND h.id = c.id AND h.revision = c.revision))
   + (SELECT count(*) FROM ecl c WHERE c.reason IS NULL AND EXISTS (SELECT 1 FROM graph_edge_heads h
      WHERE h.project_id = c.project_id AND h.id = c.id AND h.revision = c.revision)),
  'candidate_contribution_missing',
   (SELECT count(*) FROM ncl c WHERE c.reason IS NULL AND NOT EXISTS (SELECT 1 FROM graph_contributions g
      WHERE g.project_id = c.project_id AND g.id = c.contribution_id))
   + (SELECT count(*) FROM ecl c WHERE c.reason IS NULL AND NOT EXISTS (SELECT 1 FROM graph_contributions g
      WHERE g.project_id = c.project_id AND g.id = c.contribution_id)),
  'candidate_logical_head_missing',
   (SELECT count(*) FROM ncl c WHERE c.reason IS NULL AND NOT EXISTS (SELECT 1 FROM graph_node_heads h
      WHERE h.project_id = c.project_id AND h.id = c.id))
   + (SELECT count(*) FROM ecl c WHERE c.reason IS NULL AND NOT EXISTS (SELECT 1 FROM graph_edge_heads h
      WHERE h.project_id = c.project_id AND h.id = c.id)),
  'candidate_identity_missing',
   (SELECT count(*) FROM ncl c WHERE c.reason IS NULL AND NOT EXISTS (SELECT 1 FROM graph_identities i
      WHERE i.project_id = c.project_id AND i.id = c.id AND i.namespace = c.namespace
        AND i.client_key = c.client_key)),
  'head_revision_row_missing',
   (SELECT count(*) FROM graph_node_heads h WHERE h.project_id = ANY($1::uuid[]) AND NOT EXISTS
      (SELECT 1 FROM graph_nodes n WHERE n.project_id = h.project_id AND n.id = h.id AND n.revision = h.revision))
   + (SELECT count(*) FROM graph_edge_heads h WHERE h.project_id = ANY($1::uuid[]) AND NOT EXISTS
      (SELECT 1 FROM graph_edges e WHERE e.project_id = h.project_id AND e.id = h.id AND e.revision = h.revision))
 ) AS dependencies`;

/** All projects holding graph records, for a default report. */
export const PROJECTS_SQL = `SELECT DISTINCT project_id FROM graph_node_heads ORDER BY 1`;

/**
 * Runs the read-only report in one `BEGIN READ ONLY ISOLATION LEVEL REPEATABLE READ` transaction
 * (a single snapshot, always rolled back) with a transaction-local statement timeout. `client`
 * needs only SELECT. Returns plain JSON grouped by project.
 * @param {{ query(sql: string, values?: unknown[]): Promise<{ rows: any[] }> }} client
 * @param {string[]} [projectIds] every project when omitted
 * @param {{ statementTimeoutMs?: number }} [options] default 300000; 0 disables the timeout
 */
export async function dryRunReport(client, projectIds, { statementTimeoutMs = 300000 } = {}) {
  if (!Number.isInteger(statementTimeoutMs) || statementTimeoutMs < 0)
    throw new Error("statementTimeoutMs must be a non-negative integer");
  await client.query("BEGIN READ ONLY ISOLATION LEVEL REPEATABLE READ");
  try {
    await client.query(`SET LOCAL statement_timeout = ${String(statementTimeoutMs)}`);
    const ids = projectIds ?? (await client.query(PROJECTS_SQL)).rows.map((r) => r.project_id);
    const r = (await client.query(REPORT_SQL, [ids])).rows[0];
    const retention = await client
      .query(`SELECT to_regclass('public.graph_code_retention') AS t`)
      .then(async (x) =>
        x.rows[0].t
          ? (
              await client.query(
                `SELECT project_id, boundary_revision::text, node_revisions_removed::text, edge_revisions_removed::text
                 FROM graph_code_retention WHERE project_id = ANY($1::uuid[])`,
                [ids],
              )
            ).rows
          : null,
      );
    const projects = ids.map((projectId) => {
      const mine = (list) => list.filter((row) => row.project_id === projectId);
      const strip = (row) =>
        Object.fromEntries(Object.entries(row).filter(([k]) => k !== "project_id"));
      const nodes = mine(r.nodes).map(strip);
      const edges = mine(r.edges).map(strip);
      const sum = (list, key) => list.reduce((a, row) => a + Number(row[key]), 0);
      return {
        projectId,
        totals: {
          nodeRevisions: sum(nodes, "revisions"),
          nodeProvenance: sum(nodes, "provenance_rows"),
          edgeRevisions: sum(edges, "revisions"),
          edgeProvenance: sum(edges, "provenance_rows"),
          estimatedBytes: sum(nodes, "estimated_bytes") + sum(edges, "estimated_bytes"),
        },
        nodes,
        edges,
        headExclusions: mine(r.heads).map(strip),
        ownershipAmbiguities: {
          nodes: mine(r.node_ambiguities).map(strip),
          edges: mine(r.edge_ambiguities).map(strip),
        },
        retention: retention?.find((x) => x.project_id === projectId) ?? null,
      };
    });
    return {
      ruleVersion: 1,
      dryRun: true,
      note: "estimated_bytes is a pg_column_size sum of row data and provenance; reclaimed disk is measured after maintenance",
      projects,
      dependencyChecks: r.dependencies,
    };
  } finally {
    await client.query("ROLLBACK");
  }
}
