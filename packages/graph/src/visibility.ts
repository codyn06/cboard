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
] as const;

// Materialization makes visibility a boundary before search, traversal and aggregation. A document
// page is hidden from non-members (readContext false) unless every node it cites is visible to them,
// so prose never carries what a cited node would not (product definition section 9).
// Candidate filters use alias g and bound parameters, before provenance and citation checks.
export function graphVisibility(
  includeDocuments: boolean,
  edgeFilter = "true",
  nodeFilter = "true",
) {
  return `WITH n AS MATERIALIZED (
 SELECT g.*, t.layer, COALESCE((SELECT jsonb_agg(p.locator ORDER BY p.ordinal) FROM graph_node_provenance p WHERE (p.project_id,p.id,p.revision)=(g.project_id,g.id,g.revision)), '[]'::jsonb) provenance
 FROM graph_nodes g JOIN graph_node_heads h USING(project_id,id,revision) JOIN graph_node_types t USING(type)
 WHERE g.project_id=$1 AND (${nodeFilter}) ${includeDocuments ? "" : "AND t.layer<>'documents'"} AND ($3::boolean OR g.lifecycle='active') AND ($2::boolean OR
 (t.layer<>'project_context' AND NOT EXISTS (SELECT 1 FROM graph_node_provenance p WHERE (p.project_id,p.id,p.revision)=(g.project_id,g.id,g.revision) AND p.locator->>'kind'='repo')))
 AND ($2::boolean OR t.layer<>'documents' OR NOT EXISTS (
  SELECT 1 FROM regexp_matches(g.body, '\\[\\[cite:([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})\\]\\]', 'g') m
  WHERE NOT EXISTS (
   SELECT 1 FROM graph_nodes c JOIN graph_node_heads ch USING(project_id,id,revision) JOIN graph_node_types ct USING(type)
   WHERE c.project_id=g.project_id AND c.id=lower(m[1])::uuid AND c.lifecycle='active'
   AND ct.layer NOT IN ('project_context','documents')
   AND NOT EXISTS (SELECT 1 FROM graph_node_provenance p WHERE (p.project_id,p.id,p.revision)=(c.project_id,c.id,c.revision) AND p.locator->>'kind'='repo'))))
), e AS MATERIALIZED (
 SELECT g.*, COALESCE((SELECT jsonb_agg(p.locator ORDER BY p.ordinal) FROM graph_edge_provenance p WHERE (p.project_id,p.id,p.revision)=(g.project_id,g.id,g.revision)), '[]'::jsonb) provenance
 FROM graph_edges g JOIN graph_edge_heads h USING(project_id,id,revision)
 JOIN n a ON a.id=g.from_id JOIN n b ON b.id=g.to_id
 WHERE g.project_id=$1 AND (${edgeFilter}) AND ($3::boolean OR g.lifecycle='active') AND ($2::boolean OR NOT EXISTS
 (SELECT 1 FROM graph_edge_provenance p WHERE (p.project_id,p.id,p.revision)=(g.project_id,g.id,g.revision) AND p.locator->>'kind'='repo'))
) `;
}
export const visible = graphVisibility(true);
/** Default reads leave the documents layer out (ADR 0002): pages are a reading layer, not knowledge. */
export const visibleNoDocs = graphVisibility(false);
