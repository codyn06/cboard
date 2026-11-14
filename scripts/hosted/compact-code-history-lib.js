// Read-only dry-run report for code history compaction (ADR 0003, rule version 1). Plain SELECTs
// only, so a read-only database role can run it. The eligibility CTEs mirror
// cboard_compact_code_history in migration 017; tests/integration/code-history-compaction.test.ts
// asserts that the two give the same counts. Result sets are aggregates (grouped counts).

const KNOWN = `^code:[0-9a-f]{32}$`;

/** $1 is a uuid[] of project ids. Yields: ns, owned (head nodes), cn (node candidates), ce (edge candidates). */
const CTES = `
ns AS (
  SELECT DISTINCT n.project_id, n.namespace FROM graph_node_heads h
   JOIN graph_nodes n ON n.project_id = h.project_id AND n.id = h.id AND n.revision = h.revision
   JOIN graph_node_types t ON t.type = n.type AND t.layer = 'project_context'
  WHERE h.project_id = ANY($1::uuid[]) AND n.type = 'repository' AND n.namespace ~ '${KNOWN}'),
owned AS (
  SELECT n.project_id, n.id, n.namespace, n.client_key, n.type, h.revision AS head_revision
  FROM graph_node_heads h
   JOIN graph_nodes n ON n.project_id = h.project_id AND n.id = h.id AND n.revision = h.revision
   JOIN graph_node_types t ON t.type = n.type AND t.layer = 'project_context'
  WHERE h.project_id = ANY($1::uuid[])
   AND EXISTS (SELECT 1 FROM ns WHERE ns.project_id = n.project_id AND ns.namespace = n.namespace)
   AND n.client_key IS NOT NULL
   AND EXISTS (SELECT 1 FROM graph_identities i WHERE i.project_id = n.project_id AND i.id = n.id
                AND i.namespace = n.namespace AND i.client_key = n.client_key)),
nrev AS (
  SELECT n.*, h.revision AS head_revision, pg_column_size(n.*) AS row_bytes,
   (SELECT count(*) FROM graph_node_provenance p
     WHERE p.project_id = n.project_id AND p.id = n.id AND p.revision = n.revision) AS prov,
   (SELECT count(*) FROM graph_node_provenance p
     WHERE p.project_id = n.project_id AND p.id = n.id AND p.revision = n.revision
       AND p.locator ->> 'kind' IS DISTINCT FROM 'repo') AS prov_other,
   (SELECT coalesce(sum(pg_column_size(p.*)), 0) FROM graph_node_provenance p
     WHERE p.project_id = n.project_id AND p.id = n.id AND p.revision = n.revision) AS prov_bytes
  FROM graph_nodes n JOIN graph_node_heads h
   ON h.project_id = n.project_id AND h.id = n.id AND h.revision <> n.revision
  WHERE n.project_id = ANY($1::uuid[])),
cn AS (
  SELECT r.* FROM nrev r JOIN owned o ON o.project_id = r.project_id AND o.id = r.id
  WHERE r.namespace = o.namespace AND r.type = o.type AND r.client_key = o.client_key
   AND r.prov > 0 AND r.prov_other = 0),
erev AS (
  SELECT e.*, h.revision AS head_revision, pg_column_size(e.*) AS row_bytes,
   e.properties ->> 'contextNamespace' AS ctx,
   (SELECT count(*) FROM graph_edge_provenance p
     WHERE p.project_id = e.project_id AND p.id = e.id AND p.revision = e.revision) AS prov,
   (SELECT count(*) FROM graph_edge_provenance p
     WHERE p.project_id = e.project_id AND p.id = e.id AND p.revision = e.revision
       AND p.locator ->> 'kind' IS DISTINCT FROM 'repo') AS prov_other,
   (SELECT coalesce(sum(pg_column_size(p.*)), 0) FROM graph_edge_provenance p
     WHERE p.project_id = e.project_id AND p.id = e.id AND p.revision = e.revision) AS prov_bytes
  FROM graph_edges e JOIN graph_edge_heads h
   ON h.project_id = e.project_id AND h.id = e.id AND h.revision <> e.revision
  WHERE e.project_id = ANY($1::uuid[])),
ce AS (
  SELECT r.* FROM erev r
  WHERE EXISTS (SELECT 1 FROM ns WHERE ns.project_id = r.project_id AND ns.namespace = r.ctx)
   AND EXISTS (SELECT 1 FROM owned o WHERE o.project_id = r.project_id AND o.id = r.from_id AND o.namespace = r.ctx)
   AND EXISTS (SELECT 1 FROM owned o WHERE o.project_id = r.project_id AND o.id = r.to_id AND o.namespace = r.ctx)
   AND r.prov > 0 AND r.prov_other = 0)`;

export const QUERIES = {
  // Candidate node revisions with their provenance rows and estimated bytes.
  nodes: `WITH ${CTES}
    SELECT project_id, namespace, type, lifecycle, count(*)::int AS revisions,
     sum(prov)::int AS provenance_rows,
     sum(row_bytes + prov_bytes)::bigint AS estimated_bytes
    FROM cn GROUP BY 1, 2, 3, 4 ORDER BY 1, 2, 3, 4`,
  edges: `WITH ${CTES}
    SELECT project_id, ctx AS namespace, type, lifecycle, count(*)::int AS revisions,
     sum(prov)::int AS provenance_rows,
     sum(row_bytes + prov_bytes)::bigint AS estimated_bytes
    FROM ce GROUP BY 1, 2, 3, 4 ORDER BY 1, 2, 3, 4`,
  // Heads that stay: logical records in known code namespaces, by lifecycle.
  heads: `WITH ${CTES}
    SELECT o.project_id, 'node' AS kind, n.lifecycle, count(*)::int AS heads
    FROM owned o JOIN graph_nodes n ON n.project_id = o.project_id AND n.id = o.id AND n.revision = o.head_revision
    GROUP BY 1, 2, 3
    UNION ALL
    SELECT e.project_id, 'edge', e.lifecycle, count(*)::int
    FROM graph_edge_heads h JOIN graph_edges e ON e.project_id = h.project_id AND e.id = h.id AND e.revision = h.revision
    WHERE e.project_id = ANY($1::uuid[]) AND EXISTS (SELECT 1 FROM ns WHERE ns.project_id = e.project_id
       AND ns.namespace = e.properties ->> 'contextNamespace')
    GROUP BY 1, 2, 3 ORDER BY 1, 2, 3`,
  // Non-head revisions that stay although they look like code history: ownership is ambiguous.
  nodeAmbiguities: `WITH ${CTES}
    SELECT r.project_id,
     CASE WHEN r.namespace !~ '${KNOWN}' THEN 'namespace_not_code_sync'
          WHEN NOT EXISTS (SELECT 1 FROM ns WHERE ns.project_id = r.project_id AND ns.namespace = r.namespace)
            THEN 'namespace_without_repository_head'
          WHEN r.client_key IS NULL THEN 'no_client_key'
          WHEN NOT EXISTS (SELECT 1 FROM owned o WHERE o.project_id = r.project_id AND o.id = r.id)
            THEN 'identity_unconfirmed_or_head_unowned'
          WHEN r.prov = 0 THEN 'no_provenance'
          WHEN r.prov_other > 0 THEN 'non_repo_provenance'
          ELSE 'head_mismatch' END AS reason, count(*)::int AS revisions
    FROM nrev r JOIN graph_node_types t ON t.type = r.type AND t.layer = 'project_context'
    WHERE NOT EXISTS (SELECT 1 FROM cn WHERE cn.project_id = r.project_id AND cn.id = r.id AND cn.revision = r.revision)
    GROUP BY 1, 2 ORDER BY 1, 2`,
  edgeAmbiguities: `WITH ${CTES}
    SELECT r.project_id,
     CASE WHEN r.ctx IS NULL THEN 'no_context_namespace (not code context)'
          WHEN NOT EXISTS (SELECT 1 FROM ns WHERE ns.project_id = r.project_id AND ns.namespace = r.ctx)
            THEN 'context_namespace_unknown'
          WHEN NOT EXISTS (SELECT 1 FROM owned o WHERE o.project_id = r.project_id AND o.id = r.from_id AND o.namespace = r.ctx)
            OR NOT EXISTS (SELECT 1 FROM owned o WHERE o.project_id = r.project_id AND o.id = r.to_id AND o.namespace = r.ctx)
            THEN 'endpoint_not_owned'
          WHEN r.prov = 0 THEN 'no_provenance'
          ELSE 'non_repo_provenance' END AS reason, count(*)::int AS revisions
    FROM erev r
    WHERE NOT EXISTS (SELECT 1 FROM ce WHERE ce.project_id = r.project_id AND ce.id = r.id AND ce.revision = r.revision)
    GROUP BY 1, 2 ORDER BY 1, 2`,
  // Every count here must be 0 (rows that compaction would break).
  dependencies: `WITH ${CTES}
    SELECT 'candidate_selected_by_head' AS name,
      (SELECT count(*) FROM cn JOIN graph_node_heads h ON h.project_id = cn.project_id AND h.id = cn.id AND h.revision = cn.revision)::int
      + (SELECT count(*) FROM ce JOIN graph_edge_heads h ON h.project_id = ce.project_id AND h.id = ce.id AND h.revision = ce.revision)::int AS violations
    UNION ALL SELECT 'candidate_contribution_missing',
      (SELECT count(*) FROM cn WHERE NOT EXISTS (SELECT 1 FROM graph_contributions c
         WHERE c.project_id = cn.project_id AND c.id = cn.contribution_id))::int
      + (SELECT count(*) FROM ce WHERE NOT EXISTS (SELECT 1 FROM graph_contributions c
         WHERE c.project_id = ce.project_id AND c.id = ce.contribution_id))::int
    UNION ALL SELECT 'candidate_logical_head_missing',
      (SELECT count(*) FROM cn WHERE NOT EXISTS (SELECT 1 FROM graph_node_heads h
         WHERE h.project_id = cn.project_id AND h.id = cn.id))::int
      + (SELECT count(*) FROM ce WHERE NOT EXISTS (SELECT 1 FROM graph_edge_heads h
         WHERE h.project_id = ce.project_id AND h.id = ce.id))::int
    UNION ALL SELECT 'candidate_identity_missing',
      (SELECT count(*) FROM cn WHERE NOT EXISTS (SELECT 1 FROM graph_identities i
         WHERE i.project_id = cn.project_id AND i.id = cn.id AND i.namespace = cn.namespace
           AND i.client_key = cn.client_key))::int
    UNION ALL SELECT 'head_revision_row_missing',
      (SELECT count(*) FROM graph_node_heads h WHERE h.project_id = ANY($1::uuid[]) AND NOT EXISTS
         (SELECT 1 FROM graph_nodes n WHERE n.project_id = h.project_id AND n.id = h.id AND n.revision = h.revision))::int
      + (SELECT count(*) FROM graph_edge_heads h WHERE h.project_id = ANY($1::uuid[]) AND NOT EXISTS
         (SELECT 1 FROM graph_edges e WHERE e.project_id = h.project_id AND e.id = h.id AND e.revision = h.revision))::int`,
};

/** All projects holding graph records, for a default report. */
export const PROJECTS_SQL = `SELECT DISTINCT project_id FROM graph_node_heads ORDER BY 1`;

/**
 * Runs the read-only report. `client` needs only SELECT. Returns plain JSON grouped by project.
 * @param {{ query(sql: string, values?: unknown[]): Promise<{ rows: any[] }> }} client
 * @param {string[]} [projectIds] every project when omitted
 */
export async function dryRunReport(client, projectIds) {
  const ids = projectIds ?? (await client.query(PROJECTS_SQL)).rows.map((r) => r.project_id);
  const rows = {};
  for (const [name, sql] of Object.entries(QUERIES))
    rows[name] = (await client.query(sql, [ids])).rows;
  const retention = await client
    .query(`SELECT to_regclass('public.graph_code_retention') AS t`)
    .then(async (r) =>
      r.rows[0].t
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
    const mine = (name) => rows[name].filter((r) => r.project_id === projectId);
    const strip = (row) =>
      Object.fromEntries(Object.entries(row).filter(([k]) => k !== "project_id"));
    const nodes = mine("nodes").map(strip);
    const edges = mine("edges").map(strip);
    const sum = (list, key) => list.reduce((a, r) => a + Number(r[key]), 0);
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
      headExclusions: mine("heads").map(strip),
      ownershipAmbiguities: {
        nodes: mine("nodeAmbiguities").map(strip),
        edges: mine("edgeAmbiguities").map(strip),
      },
      retention: retention?.find((r) => r.project_id === projectId) ?? null,
    };
  });
  const dependencyChecks = Object.fromEntries(rows.dependencies.map((r) => [r.name, r.violations]));
  return {
    ruleVersion: 1,
    dryRun: true,
    note: "estimated_bytes is a pg_column_size sum of row data and provenance; reclaimed disk is measured after maintenance",
    projects,
    dependencyChecks,
  };
}
