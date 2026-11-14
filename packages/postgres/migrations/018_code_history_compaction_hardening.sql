-- 018: harden cboard_compact_code_history (reviewer findings on 017).
--  * search_path ends with pg_temp, so a temp object can never shadow a catalog or public object;
--    the function's own temp tables are referenced as pg_temp.cc_nodes / pg_temp.cc_edges.
--  * The advisory lock key is p_project::text (canonical lowercase uuid). The contribution service
--    now takes hashtextextended($1::uuid::text, 0) for the same project, so both sides always lock
--    the same key whatever spelling of the uuid a caller passes.
-- Body otherwise identical to 017 (rule version 1). 017 is left untouched so the migration list
-- stays append-only.
CREATE OR REPLACE FUNCTION cboard_compact_code_history(p_actor uuid, p_project uuid, p_dry_run boolean DEFAULT true)
 RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
 c_rule constant integer := 1;
 v_counts jsonb;
 v_boundary bigint;
 v_before bigint;
 v_nodes bigint;
 v_edges bigint;
BEGIN
 IF p_actor IS NULL OR p_project IS NULL OR p_dry_run IS NULL
    OR cboard_member_role(p_project, p_actor) IS DISTINCT FROM 'owner' THEN
  RAISE EXCEPTION 'only the project owner may do this' USING ERRCODE = 'CB403';
 END IF;
 -- The lock the contribution service takes first, then the project row (as 013).
 PERFORM pg_advisory_xact_lock(hashtextextended(p_project::text, 0));
 PERFORM cboard_lifecycle_project(p_actor, p_project);

 DROP TABLE IF EXISTS pg_temp.cc_nodes;
 DROP TABLE IF EXISTS pg_temp.cc_edges;
 CREATE TEMP TABLE pg_temp.cc_nodes ON COMMIT DROP AS
  WITH ns AS (
   SELECT DISTINCT n.namespace FROM graph_node_heads h
    JOIN graph_nodes n ON n.project_id = h.project_id AND n.id = h.id AND n.revision = h.revision
    JOIN graph_node_types t ON t.type = n.type AND t.layer = 'project_context'
   WHERE h.project_id = p_project AND n.type = 'repository' AND n.namespace ~ '^code:[0-9a-f]{32}$'),
  owned AS (
   SELECT n.id, n.namespace, n.client_key, n.type, h.revision AS head_revision
   FROM graph_node_heads h
    JOIN graph_nodes n ON n.project_id = h.project_id AND n.id = h.id AND n.revision = h.revision
    JOIN graph_node_types t ON t.type = n.type AND t.layer = 'project_context'
   WHERE h.project_id = p_project AND n.namespace IN (SELECT namespace FROM ns)
    AND n.client_key IS NOT NULL
    AND EXISTS (SELECT 1 FROM graph_identities i WHERE i.project_id = p_project AND i.id = n.id
                 AND i.namespace = n.namespace AND i.client_key = n.client_key))
  SELECT n.id, n.revision, n.type, n.namespace, n.lifecycle, n.graph_revision
  FROM graph_nodes n JOIN owned o ON o.id = n.id
  WHERE n.project_id = p_project AND n.revision <> o.head_revision
   AND n.namespace = o.namespace AND n.type = o.type AND n.client_key = o.client_key
   AND EXISTS (SELECT 1 FROM graph_node_provenance p
                WHERE p.project_id = p_project AND p.id = n.id AND p.revision = n.revision)
   AND NOT EXISTS (SELECT 1 FROM graph_node_provenance p
                    WHERE p.project_id = p_project AND p.id = n.id AND p.revision = n.revision
                      AND p.locator ->> 'kind' IS DISTINCT FROM 'repo');
 CREATE TEMP TABLE pg_temp.cc_edges ON COMMIT DROP AS
  WITH ns AS (
   SELECT DISTINCT n.namespace FROM graph_node_heads h
    JOIN graph_nodes n ON n.project_id = h.project_id AND n.id = h.id AND n.revision = h.revision
    JOIN graph_node_types t ON t.type = n.type AND t.layer = 'project_context'
   WHERE h.project_id = p_project AND n.type = 'repository' AND n.namespace ~ '^code:[0-9a-f]{32}$'),
  owned AS (
   SELECT n.id, n.namespace
   FROM graph_node_heads h
    JOIN graph_nodes n ON n.project_id = h.project_id AND n.id = h.id AND n.revision = h.revision
    JOIN graph_node_types t ON t.type = n.type AND t.layer = 'project_context'
   WHERE h.project_id = p_project AND n.namespace IN (SELECT namespace FROM ns)
    AND n.client_key IS NOT NULL
    AND EXISTS (SELECT 1 FROM graph_identities i WHERE i.project_id = p_project AND i.id = n.id
                 AND i.namespace = n.namespace AND i.client_key = n.client_key))
  SELECT e.id, e.revision, e.type, e.lifecycle, e.graph_revision,
         e.properties ->> 'contextNamespace' AS namespace
  FROM graph_edges e JOIN graph_edge_heads h ON h.project_id = e.project_id AND h.id = e.id
  WHERE e.project_id = p_project AND e.revision <> h.revision
   AND e.properties ->> 'contextNamespace' IN (SELECT namespace FROM ns)
   AND EXISTS (SELECT 1 FROM owned o WHERE o.id = e.from_id
                AND o.namespace = e.properties ->> 'contextNamespace')
   AND EXISTS (SELECT 1 FROM owned o WHERE o.id = e.to_id
                AND o.namespace = e.properties ->> 'contextNamespace')
   AND EXISTS (SELECT 1 FROM graph_edge_provenance p
                WHERE p.project_id = p_project AND p.id = e.id AND p.revision = e.revision)
   AND NOT EXISTS (SELECT 1 FROM graph_edge_provenance p
                    WHERE p.project_id = p_project AND p.id = e.id AND p.revision = e.revision
                      AND p.locator ->> 'kind' IS DISTINCT FROM 'repo');

 SELECT jsonb_build_object(
   'nodeRevisions', (SELECT count(*) FROM pg_temp.cc_nodes),
   'nodeProvenance', (SELECT count(*) FROM pg_temp.cc_nodes c JOIN graph_node_provenance p
      ON p.project_id = p_project AND p.id = c.id AND p.revision = c.revision),
   'edgeRevisions', (SELECT count(*) FROM pg_temp.cc_edges),
   'edgeProvenance', (SELECT count(*) FROM pg_temp.cc_edges c JOIN graph_edge_provenance p
      ON p.project_id = p_project AND p.id = c.id AND p.revision = c.revision),
   'byNodeType', coalesce((SELECT jsonb_object_agg(type, n) FROM
      (SELECT type, count(*) AS n FROM pg_temp.cc_nodes GROUP BY type) s), '{}'::jsonb),
   'byEdgeType', coalesce((SELECT jsonb_object_agg(type, n) FROM
      (SELECT type, count(*) AS n FROM pg_temp.cc_edges GROUP BY type) s), '{}'::jsonb),
   'byLifecycle', coalesce((SELECT jsonb_object_agg(lifecycle, n) FROM
      (SELECT lifecycle, count(*) AS n FROM pg_temp.cc_nodes GROUP BY lifecycle) s), '{}'::jsonb),
   'byNamespace', coalesce((SELECT jsonb_object_agg(namespace, n) FROM
      (SELECT namespace, count(*) AS n FROM pg_temp.cc_nodes GROUP BY namespace) s), '{}'::jsonb))
  INTO v_counts;
 SELECT coalesce(max(m), 0) INTO v_boundary FROM
  (SELECT max(graph_revision) AS m FROM pg_temp.cc_nodes UNION ALL SELECT max(graph_revision) FROM pg_temp.cc_edges) s;
 SELECT boundary_revision INTO v_before FROM graph_code_retention WHERE project_id = p_project;
 v_boundary := greatest(v_boundary, coalesce(v_before, 0));

 IF NOT p_dry_run THEN
  PERFORM set_config('cboard.code_compaction', p_project::text, true);
  DELETE FROM graph_node_provenance p USING pg_temp.cc_nodes c
   WHERE p.project_id = p_project AND p.id = c.id AND p.revision = c.revision;
  DELETE FROM graph_edge_provenance p USING pg_temp.cc_edges c
   WHERE p.project_id = p_project AND p.id = c.id AND p.revision = c.revision;
  DELETE FROM graph_edges e USING pg_temp.cc_edges c
   WHERE e.project_id = p_project AND e.id = c.id AND e.revision = c.revision;
  DELETE FROM graph_nodes n USING pg_temp.cc_nodes c
   WHERE n.project_id = p_project AND n.id = c.id AND n.revision = c.revision;
  PERFORM set_config('cboard.code_compaction', '', true);
  v_nodes := (v_counts ->> 'nodeRevisions')::bigint;
  v_edges := (v_counts ->> 'edgeRevisions')::bigint;
  IF v_nodes + v_edges > 0 THEN
   INSERT INTO graph_code_retention(project_id, boundary_revision, node_revisions_removed,
                                    edge_revisions_removed, actor_id)
   VALUES (p_project, v_boundary, v_nodes, v_edges, p_actor)
   ON CONFLICT (project_id) DO UPDATE SET boundary_revision = excluded.boundary_revision,
    node_revisions_removed = graph_code_retention.node_revisions_removed + excluded.node_revisions_removed,
    edge_revisions_removed = graph_code_retention.edge_revisions_removed + excluded.edge_revisions_removed,
    compacted_at = now(), actor_id = excluded.actor_id;
  END IF;
 END IF;
 INSERT INTO graph_code_compactions(project_id, actor_id, rule_version, dry_run, counts, boundary_revision)
 VALUES (p_project, p_actor, c_rule, p_dry_run, v_counts, v_boundary);
 RETURN v_counts || jsonb_build_object('dryRun', p_dry_run, 'ruleVersion', c_rule,
                                       'boundaryRevision', v_boundary);
END $$;

