-- Project lifecycle (#92, ADR 0001). The owner archives a project (reversible, hides it from
-- public view), restores it, or deletes it for good once it is archived. The runtime role keeps
-- read-only table access; every write goes through the SECURITY DEFINER functions below (as in
-- 009 to 012). Errors use SQLSTATE CB400 (bad input), CB403 (not allowed), CB409 (conflict), as
-- in 011. Trust boundary (as in 009): the API passes only the principal of a verified session.
-- Only the owner (project_members role 'owner') may call them; agents have no path to them.

ALTER TABLE projects ADD COLUMN archived_at timestamptz;
-- Visibility before archiving, put back on restore. Set exactly while the project is archived.
ALTER TABLE projects ADD COLUMN archived_visibility text
 CHECK (archived_visibility IN ('private','public'));
ALTER TABLE projects ADD CONSTRAINT projects_archived_pair
 CHECK ((archived_at IS NULL) = (archived_visibility IS NULL));

-- Minimal record kept outside the project's data, so it survives deletion: project_id is
-- deliberately not a foreign key. Append-only; the runtime may read it and never write it.
CREATE TABLE project_lifecycle_events (
 id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
 project_id uuid NOT NULL,
 project_name text NOT NULL,
 action text NOT NULL CHECK (action IN ('archive','restore','delete')),
 actor_id uuid NOT NULL,
 at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX project_lifecycle_events_project ON project_lifecycle_events(project_id);
CREATE TRIGGER immutable BEFORE UPDATE OR DELETE ON project_lifecycle_events
 FOR EACH ROW EXECUTE FUNCTION deny_mutation();
CREATE TRIGGER no_truncate BEFORE TRUNCATE ON project_lifecycle_events
 FOR EACH STATEMENT EXECUTE FUNCTION deny_mutation();
REVOKE ALL ON project_lifecycle_events FROM PUBLIC;
GRANT SELECT ON project_lifecycle_events TO cboard_runtime;

-- The append-only guard (001, 006, 007) lets exactly one thing through: a DELETE made by the
-- owner of cboard_delete_project while that function has set the transaction-local setting
-- cboard.project_delete to the project being deleted. The setting dies with the transaction and
-- takes no table lock (unlike ALTER TABLE ... DISABLE TRIGGER, which needs ACCESS EXCLUSIVE), so
-- other sessions keep their guards. It is an allowlist: any other role that sets the value by
-- hand is still refused, rows of another project are refused, and the lifecycle record is never
-- deletable.
CREATE OR REPLACE FUNCTION deny_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
  v_setting text := coalesce(current_setting('cboard.project_delete', true), '');
  v_project text;
BEGIN
  IF TG_OP = 'DELETE' AND v_setting <> '' AND TG_TABLE_NAME <> 'project_lifecycle_events'
     AND current_user = (SELECT pg_catalog.pg_get_userbyid(p.proowner) FROM pg_catalog.pg_proc p
                          WHERE p.oid = 'public.cboard_delete_project(uuid,uuid,text)'::regprocedure) THEN
    v_project := to_jsonb(OLD) ->> 'project_id';
    IF v_project IS NULL OR v_project = v_setting THEN
      RETURN OLD;
    END IF;
  END IF;
  RAISE EXCEPTION '% on % is not allowed: table is append-only', TG_OP, TG_TABLE_NAME
    USING ERRCODE = 'integrity_constraint_violation';
END $$;

-- Owner check shared by the three functions; locks the project row against concurrent changes.
-- One error for "not the owner", "not a member" and "no such project": no existence oracle.
CREATE FUNCTION cboard_lifecycle_project(p_actor uuid, p_project uuid)
 RETURNS projects LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_project projects;
BEGIN
 IF p_actor IS NULL OR p_project IS NULL
    OR cboard_member_role(p_project, p_actor) IS DISTINCT FROM 'owner' THEN
  RAISE EXCEPTION 'only the project owner may do this' USING ERRCODE = 'CB403';
 END IF;
 SELECT * INTO v_project FROM projects WHERE id = p_project FOR UPDATE;
 IF NOT FOUND THEN
  RAISE EXCEPTION 'only the project owner may do this' USING ERRCODE = 'CB403';
 END IF;
 RETURN v_project;
END $$;
REVOKE ALL ON FUNCTION cboard_lifecycle_project(uuid, uuid) FROM PUBLIC;

CREATE FUNCTION cboard_archive_project(p_actor uuid, p_project uuid)
 RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_project projects := cboard_lifecycle_project(p_actor, p_project);
BEGIN
 IF v_project.archived_at IS NOT NULL THEN
  RAISE EXCEPTION 'project is already archived' USING ERRCODE = 'CB409';
 END IF;
 UPDATE projects SET archived_at = now(), archived_visibility = visibility, visibility = 'private'
  WHERE id = p_project;
 INSERT INTO project_lifecycle_events(project_id, project_name, action, actor_id)
 VALUES (p_project, v_project.title, 'archive', p_actor);
END $$;

CREATE FUNCTION cboard_restore_project(p_actor uuid, p_project uuid)
 RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_project projects := cboard_lifecycle_project(p_actor, p_project);
BEGIN
 IF v_project.archived_at IS NULL THEN
  RAISE EXCEPTION 'project is not archived' USING ERRCODE = 'CB409';
 END IF;
 UPDATE projects SET visibility = archived_visibility, archived_at = NULL, archived_visibility = NULL
  WHERE id = p_project;
 INSERT INTO project_lifecycle_events(project_id, project_name, action, actor_id)
 VALUES (p_project, v_project.title, 'restore', p_actor);
END $$;

-- Permanent. Refuses unless the project is archived and the name matches exactly.
CREATE FUNCTION cboard_delete_project(p_actor uuid, p_project uuid, p_confirm_name text)
 RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_project projects := cboard_lifecycle_project(p_actor, p_project);
 v_clients uuid[];
BEGIN
 IF v_project.archived_at IS NULL THEN
  RAISE EXCEPTION 'archive the project before deleting it' USING ERRCODE = 'CB409';
 END IF;
 IF p_confirm_name IS DISTINCT FROM v_project.title THEN
  RAISE EXCEPTION 'confirmation name does not match' USING ERRCODE = 'CB400';
 END IF;
 PERFORM set_config('cboard.project_delete', p_project::text, true);
 -- Boards: files and log are append-only; elements, sequence and boards follow.
 DELETE FROM whiteboard_element_log
  WHERE board_id IN (SELECT id FROM whiteboards WHERE project_id = p_project);
 DELETE FROM whiteboard_files
  WHERE board_id IN (SELECT id FROM whiteboards WHERE project_id = p_project);
 DELETE FROM whiteboard_elements
  WHERE board_id IN (SELECT id FROM whiteboards WHERE project_id = p_project);
 DELETE FROM whiteboard_seq
  WHERE board_id IN (SELECT id FROM whiteboards WHERE project_id = p_project);
 DELETE FROM whiteboards WHERE project_id = p_project;
 -- Graph. Foreign keys between nodes, edges, heads and contributions are deferred; provenance
 -- and identities are not, so they go first.
 DELETE FROM graph_node_provenance WHERE project_id = p_project;
 DELETE FROM graph_edge_provenance WHERE project_id = p_project;
 DELETE FROM graph_identities WHERE project_id = p_project;
 DELETE FROM graph_edges WHERE project_id = p_project;
 DELETE FROM graph_nodes WHERE project_id = p_project;
 DELETE FROM graph_edge_heads WHERE project_id = p_project;
 DELETE FROM graph_node_heads WHERE project_id = p_project;
 DELETE FROM graph_contributions WHERE project_id = p_project;
 DELETE FROM graph_sequences WHERE project_id = p_project;
 -- Access: device grants point at tokens, tokens at grants, grants at members and clients.
 DELETE FROM device_grants
  WHERE project_id = p_project
     OR token_id IN (SELECT t.id FROM access_tokens t JOIN agent_grants g ON g.id = t.grant_id
                      WHERE g.project_id = p_project);
 DELETE FROM access_tokens
  WHERE grant_id IN (SELECT id FROM agent_grants WHERE project_id = p_project);
 SELECT coalesce(array_agg(DISTINCT client_id), '{}') INTO v_clients
  FROM agent_grants WHERE project_id = p_project;
 DELETE FROM agent_grants WHERE project_id = p_project;
 -- A token's client is created with its grant (010); drop it once no grant uses it.
 DELETE FROM agent_clients c WHERE c.id = ANY (v_clients)
  AND NOT EXISTS (SELECT 1 FROM agent_grants g WHERE g.client_id = c.id);
 DELETE FROM project_invitations WHERE project_id = p_project;
 DELETE FROM project_members WHERE project_id = p_project;
 DELETE FROM projects WHERE id = p_project;
 INSERT INTO project_lifecycle_events(project_id, project_name, action, actor_id)
 VALUES (p_project, v_project.title, 'delete', p_actor);
 PERFORM set_config('cboard.project_delete', '', true);
END $$;

REVOKE ALL ON FUNCTION cboard_archive_project(uuid, uuid), cboard_restore_project(uuid, uuid),
 cboard_delete_project(uuid, uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION cboard_archive_project(uuid, uuid), cboard_restore_project(uuid, uuid),
 cboard_delete_project(uuid, uuid, text) TO cboard_runtime;
