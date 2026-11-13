// Materialization makes visibility a boundary before search, traversal and aggregation.
export const visible = `WITH n AS MATERIALIZED (
 SELECT g.*, t.layer, COALESCE((SELECT jsonb_agg(p.locator ORDER BY p.ordinal) FROM graph_node_provenance p WHERE (p.project_id,p.id,p.revision)=(g.project_id,g.id,g.revision)), '[]'::jsonb) provenance
 FROM graph_nodes g JOIN graph_node_heads h USING(project_id,id,revision) JOIN graph_node_types t USING(type)
 WHERE g.project_id=$1 AND ($3::boolean OR g.lifecycle='active') AND ($2::boolean OR
 (t.layer<>'project_context' AND NOT EXISTS (SELECT 1 FROM graph_node_provenance p WHERE (p.project_id,p.id,p.revision)=(g.project_id,g.id,g.revision) AND p.locator->>'kind'='repo')))
), e AS MATERIALIZED (
 SELECT g.*, COALESCE((SELECT jsonb_agg(p.locator ORDER BY p.ordinal) FROM graph_edge_provenance p WHERE (p.project_id,p.id,p.revision)=(g.project_id,g.id,g.revision)), '[]'::jsonb) provenance
 FROM graph_edges g JOIN graph_edge_heads h USING(project_id,id,revision)
 JOIN n a ON a.id=g.from_id JOIN n b ON b.id=g.to_id
 WHERE g.project_id=$1 AND ($3::boolean OR g.lifecycle='active') AND ($2::boolean OR NOT EXISTS
 (SELECT 1 FROM graph_edge_provenance p WHERE (p.project_id,p.id,p.revision)=(g.project_id,g.id,g.revision) AND p.locator->>'kind'='repo'))
) `;
/** Default reads leave the documents layer out (ADR 0002): pages are a reading layer, not knowledge. */
export const visibleNoDocs = visible.replace(
  "WHERE g.project_id=$1 AND (",
  "WHERE g.project_id=$1 AND t.layer<>'documents' AND (",
);
