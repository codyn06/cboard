// Keep search available inside CTEs, but never transfer the stored tsvector in node results.
export const NODE_COLUMNS = [
  "id",
  "project_id",
  "revision",
  "type",
  "title",
  "body",
  "status",
  "aliases",
  "properties",
  "derivation",
  "lifecycle",
  "namespace",
  "client_key",
  "created_by",
  "contribution_id",
  "created_at",
  "graph_revision",
  "reason",
  "merged_into",
  "layer",
  "provenance",
  "is_public",
] as const;

// Publish gate (#192): a reader without project context sees a hand-written node only when it is
// marked public (graph_node_public). Repo-derived and project_context nodes stay hidden for them.
// Materialization makes visibility a boundary before search, traversal and aggregation. A document
// page is hidden from non-members (readContext false) unless every node it cites is visible to them,
// so prose never carries what a cited node would not (product definition section 9).
// Candidate filters use alias g and bound parameters, before provenance and citation checks.
export function graphVisibility(
  includeDocuments: boolean,
  edgeFilter = "true",
  nodeFilter = "true",
) {
  return visibility(includeDocuments, edgeFilter, nodeFilter, false);
}

export function graphVisibilityIds(
  includeDocuments: boolean,
  edgeFilter: string,
  nodeFilter: string,
  candidateCtes = "",
) {
  return visibility(includeDocuments, edgeFilter, nodeFilter, true, candidateCtes);
}

/** SQL: the node (head row, alias) is marked public (graph_node_public). */
export const markedPublicSql = (alias: string) =>
  `EXISTS (SELECT 1 FROM graph_node_public np WHERE np.project_id=${alias}.project_id AND np.node_id=${alias}.id)`;
/**
 * SQL: the node (head row, alias) is hand-written, so it can be marked public: not in the
 * project_context layer (`layer` is an SQL expression for its layer) and with no repo provenance.
 */
export const handWrittenSql = (alias: string, layer: string) =>
  `(${layer}<>'project_context' AND NOT EXISTS (SELECT 1 FROM graph_node_provenance hp WHERE (hp.project_id,hp.id,hp.revision)=(${alias}.project_id,${alias}.id,${alias}.revision) AND hp.locator->>'kind'='repo'))`;
const marked = markedPublicSql;

function visibility(
  includeDocuments: boolean,
  edgeFilter: string,
  nodeFilter: string,
  idsOnly: boolean,
  candidateCtes = "",
) {
  // Semi-joins let PostgreSQL hash endpoint ids instead of repeatedly scanning materialized nodes.
  return `WITH ${candidateCtes}n AS MATERIALIZED (
 SELECT ${idsOnly ? "g.id, g.contribution_id" : `g.*, t.layer, COALESCE((SELECT jsonb_agg(p.locator ORDER BY p.ordinal) FROM graph_node_provenance p WHERE (p.project_id,p.id,p.revision)=(g.project_id,g.id,g.revision)), '[]'::jsonb) provenance, ${marked("g")} is_public`}
 FROM graph_nodes g JOIN graph_node_heads h USING(project_id,id,revision) JOIN graph_node_types t USING(type)
 WHERE g.project_id=$1 AND (${nodeFilter}) ${includeDocuments ? "" : "AND t.layer<>'documents'"} AND ($3::boolean OR g.lifecycle='active') AND ($2::boolean OR
 ${handWrittenSql("g", "t.layer")})
 AND ($2::boolean OR ${marked("g")})
 AND ($2::boolean OR t.layer<>'documents' OR NOT EXISTS (
  SELECT 1 FROM regexp_matches(g.body, '\\[\\[cite:([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})\\]\\]', 'g') m
  WHERE NOT EXISTS (
   SELECT 1 FROM graph_nodes c JOIN graph_node_heads ch USING(project_id,id,revision) JOIN graph_node_types ct USING(type)
   WHERE c.project_id=g.project_id AND c.id=lower(m[1])::uuid AND c.lifecycle='active'
   AND ct.layer<>'documents' AND ${handWrittenSql("c", "ct.layer")} AND ${marked("c")})))
), e AS MATERIALIZED (
 SELECT ${idsOnly ? "g.id, g.contribution_id" : "g.*, COALESCE((SELECT jsonb_agg(p.locator ORDER BY p.ordinal) FROM graph_edge_provenance p WHERE (p.project_id,p.id,p.revision)=(g.project_id,g.id,g.revision)), '[]'::jsonb) provenance"}
 FROM graph_edges g JOIN graph_edge_heads h USING(project_id,id,revision)
 WHERE g.project_id=$1 AND (${edgeFilter}) AND ${
   // Id-only reads can span thousands of nodes; one array avoids plans that rescan n per edge.
   idsOnly
     ? "g.from_id = ANY(ARRAY(SELECT id FROM n)) AND g.to_id = ANY(ARRAY(SELECT id FROM n))"
     : "g.from_id IN (SELECT id FROM n) AND g.to_id IN (SELECT id FROM n)"
 }
 AND ($3::boolean OR g.lifecycle='active') AND ($2::boolean OR NOT EXISTS
 (SELECT 1 FROM graph_edge_provenance p WHERE (p.project_id,p.id,p.revision)=(g.project_id,g.id,g.revision) AND p.locator->>'kind'='repo'))
) `;
}
export const visible = graphVisibility(true);
/** Default reads leave the documents layer out (ADR 0002): pages are a reading layer, not knowledge. */
export const visibleNoDocs = graphVisibility(false);
