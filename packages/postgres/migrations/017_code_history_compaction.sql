-- Code history compaction (ADR 0003). Superseded revisions of importer-owned code nodes and edges
-- can be removed by an owner-run maintenance function; nothing else changes. Heads and their
-- selected revisions and provenance, identities, contributions (digests and receipts) and every
-- knowledge, document and whiteboard record stay. The runtime role gets no execute right and no
-- delete right: the append-only guard stays in force for it.

-- Per-project boundary: history of imported code up to this graph revision may be incomplete.
-- Readers (a later change) turn it into an explicit retention-gap result. Removed with the
-- project through the foreign key (no row triggers here, so the cascade is not blocked).
CREATE TABLE graph_code_retention (
 project_id uuid PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
 boundary_revision bigint NOT NULL CHECK (boundary_revision >= 0),
 node_revisions_removed bigint NOT NULL DEFAULT 0,
 edge_revisions_removed bigint NOT NULL DEFAULT 0,
 compacted_at timestamptz NOT NULL DEFAULT now(),
 actor_id uuid NOT NULL
);

-- One audit receipt per call, dry runs included. Rows are never updated.
CREATE TABLE graph_code_compactions (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
 project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
 actor_id uuid NOT NULL,
 rule_version integer NOT NULL,
 dry_run boolean NOT NULL,
 counts jsonb NOT NULL,
 boundary_revision bigint NOT NULL,
 at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX graph_code_compactions_project ON graph_code_compactions(project_id, at);
CREATE TRIGGER immutable BEFORE UPDATE ON graph_code_compactions
 FOR EACH ROW EXECUTE FUNCTION deny_mutation();
REVOKE ALL ON graph_code_retention, graph_code_compactions FROM PUBLIC;
GRANT SELECT ON graph_code_retention, graph_code_compactions TO cboard_runtime;

-- Append-only guard. Two narrow bypasses, both DELETE only and both gated on the function owner
-- (current_user inside the SECURITY DEFINER function) plus a transaction-local setting that
-- dies with the transaction: cboard.project_delete (013, unchanged) and cboard.code_compaction.
-- Compaction may delete only revision rows of the four graph record tables, only of the named
-- project, and never a row a head currently selects.
CREATE OR REPLACE FUNCTION deny_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
  v_setting text := coalesce(current_setting('cboard.project_delete', true), '');
  v_compact text := coalesce(current_setting('cboard.code_compaction', true), '');
  v_project text;
  v_row jsonb;
  v_head boolean;
BEGIN
  IF TG_OP = 'DELETE' AND v_setting <> '' AND TG_TABLE_NAME <> 'project_lifecycle_events' THEN
    IF current_user = (SELECT pg_catalog.pg_get_userbyid(p.proowner) FROM pg_catalog.pg_proc p
                        WHERE p.oid = 'public.cboard_delete_project(uuid,uuid,text)'::regprocedure) THEN
      v_project := to_jsonb(OLD) ->> 'project_id';
      IF v_project IS NULL OR v_project = v_setting THEN
        RETURN OLD;
      END IF;
    END IF;
  END IF;
  IF TG_OP = 'DELETE' AND v_compact <> ''
     AND TG_TABLE_NAME IN ('graph_nodes','graph_edges','graph_node_provenance','graph_edge_provenance') THEN
    IF current_user = (SELECT pg_catalog.pg_get_userbyid(p.proowner) FROM pg_catalog.pg_proc p
                        WHERE p.oid = 'public.cboard_compact_code_history(uuid,uuid,boolean)'::regprocedure) THEN
      v_row := to_jsonb(OLD);
      IF v_row ->> 'project_id' = v_compact THEN
        IF TG_TABLE_NAME IN ('graph_nodes','graph_node_provenance') THEN
          SELECT EXISTS (SELECT 1 FROM public.graph_node_heads h
                          WHERE h.project_id = (v_row ->> 'project_id')::uuid
                            AND h.id = (v_row ->> 'id')::uuid
                            AND h.revision = (v_row ->> 'revision')::integer) INTO v_head;
        ELSE
          SELECT EXISTS (SELECT 1 FROM public.graph_edge_heads h
                          WHERE h.project_id = (v_row ->> 'project_id')::uuid
                            AND h.id = (v_row ->> 'id')::uuid
                            AND h.revision = (v_row ->> 'revision')::integer) INTO v_head;
        END IF;
        IF NOT v_head THEN
          RETURN OLD;
        END IF;
      END IF;
    END IF;
  END IF;
  RAISE EXCEPTION '% on % is not allowed: table is append-only', TG_OP, TG_TABLE_NAME
    USING ERRCODE = 'integrity_constraint_violation';
END $$;

-- Eligibility (rule version 1), exactly as ADR 0003:
--  known namespace   a code-sync namespace ('code:' + 32 hex) that has a repository head node of
--                    the project-context layer in the project;
--  owned head        a head node of a project-context type, in a known namespace, whose
--                    (namespace, client_key) identity maps to it;
--  node revision     not the head's revision, same namespace/type/client key as an owned head,
--                    at least one provenance row and every row of kind 'repo';
--  edge revision     not the head's revision, properties.contextNamespace is a known namespace,
--                    both endpoints are owned heads of that namespace, at least one provenance
--                    row and every row of kind 'repo'.
-- Anything else (other layers, other namespaces, missing identity or provenance, endpoints
-- outside the namespace) is ambiguous and stays. Retained heads include superseded, merged and
-- withdrawn ones. Dependencies: foreign keys point at heads (kept), contributions (kept) and, for
-- provenance, at the revision rows (deleted first, same candidate set). Receipts hold ids and
-- revision numbers, not row references. Nothing dangles.
-- Authorization follows 013 (project owner only). No grant to cboard_runtime: owner-run only.
CREATE FUNCTION cboard_compact_code_history(p_actor uuid, p_project uuid, p_dry_run boolean DEFAULT true)
 RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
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
 CREATE TEMP TABLE cc_nodes ON COMMIT DROP AS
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
 CREATE TEMP TABLE cc_edges ON COMMIT DROP AS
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
   'nodeRevisions', (SELECT count(*) FROM cc_nodes),
   'nodeProvenance', (SELECT count(*) FROM cc_nodes c JOIN graph_node_provenance p
      ON p.project_id = p_project AND p.id = c.id AND p.revision = c.revision),
   'edgeRevisions', (SELECT count(*) FROM cc_edges),
   'edgeProvenance', (SELECT count(*) FROM cc_edges c JOIN graph_edge_provenance p
      ON p.project_id = p_project AND p.id = c.id AND p.revision = c.revision),
   'byNodeType', coalesce((SELECT jsonb_object_agg(type, n) FROM
      (SELECT type, count(*) AS n FROM cc_nodes GROUP BY type) s), '{}'::jsonb),
   'byEdgeType', coalesce((SELECT jsonb_object_agg(type, n) FROM
      (SELECT type, count(*) AS n FROM cc_edges GROUP BY type) s), '{}'::jsonb),
   'byLifecycle', coalesce((SELECT jsonb_object_agg(lifecycle, n) FROM
      (SELECT lifecycle, count(*) AS n FROM cc_nodes GROUP BY lifecycle) s), '{}'::jsonb),
   'byNamespace', coalesce((SELECT jsonb_object_agg(namespace, n) FROM
      (SELECT namespace, count(*) AS n FROM cc_nodes GROUP BY namespace) s), '{}'::jsonb))
  INTO v_counts;
 SELECT coalesce(max(m), 0) INTO v_boundary FROM
  (SELECT max(graph_revision) AS m FROM cc_nodes UNION ALL SELECT max(graph_revision) FROM cc_edges) s;
 SELECT boundary_revision INTO v_before FROM graph_code_retention WHERE project_id = p_project;
 v_boundary := greatest(v_boundary, coalesce(v_before, 0));

 IF NOT p_dry_run THEN
  PERFORM set_config('cboard.code_compaction', p_project::text, true);
  DELETE FROM graph_node_provenance p USING cc_nodes c
   WHERE p.project_id = p_project AND p.id = c.id AND p.revision = c.revision;
  DELETE FROM graph_edge_provenance p USING cc_edges c
   WHERE p.project_id = p_project AND p.id = c.id AND p.revision = c.revision;
  DELETE FROM graph_edges e USING cc_edges c
   WHERE e.project_id = p_project AND e.id = c.id AND e.revision = c.revision;
  DELETE FROM graph_nodes n USING cc_nodes c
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
REVOKE ALL ON FUNCTION cboard_compact_code_history(uuid, uuid, boolean) FROM PUBLIC;
