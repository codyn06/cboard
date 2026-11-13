-- Archived projects are read-only (#92, ADR 0001). Every write path that stores project data
-- goes through one of the tables below, so a BEFORE trigger on each refuses the write once
-- projects.archived_at is set, whichever role, API route or tool got there. The API layer also
-- checks first for a clean error; this is the backstop that leaves no path uncovered.
-- Error: SQLSTATE CB451 with message PROJECT_ARCHIVED. Reads, token revocation and the
-- lifecycle functions (archive, restore, delete) write none of these tables except by DELETE,
-- which is not guarded, so they keep working.

CREATE FUNCTION cboard_assert_project_writable(p_project uuid)
 RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
BEGIN
 IF EXISTS (SELECT 1 FROM projects WHERE id = p_project AND archived_at IS NOT NULL) THEN
  RAISE EXCEPTION 'PROJECT_ARCHIVED' USING ERRCODE = 'CB451';
 END IF;
END $$;
REVOKE ALL ON FUNCTION cboard_assert_project_writable(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION cboard_assert_project_writable(uuid) TO cboard_runtime;

-- Tables with a project_id column; the column name is the trigger argument.
CREATE FUNCTION cboard_archived_guard_project() RETURNS trigger
 LANGUAGE plpgsql SET search_path = pg_catalog, public AS $$
BEGIN
 PERFORM cboard_assert_project_writable((to_jsonb(NEW) ->> 'project_id')::uuid);
 RETURN NEW;
END $$;

CREATE FUNCTION cboard_archived_guard_board() RETURNS trigger
 LANGUAGE plpgsql SET search_path = pg_catalog, public AS $$
BEGIN
 PERFORM cboard_assert_project_writable((SELECT project_id FROM whiteboards WHERE id = NEW.board_id));
 RETURN NEW;
END $$;

CREATE FUNCTION cboard_archived_guard_token() RETURNS trigger
 LANGUAGE plpgsql SET search_path = pg_catalog, public AS $$
BEGIN
 PERFORM cboard_assert_project_writable((SELECT project_id FROM agent_grants WHERE id = NEW.grant_id));
 RETURN NEW;
END $$;

CREATE TRIGGER archived_guard BEFORE INSERT ON graph_contributions
 FOR EACH ROW EXECUTE FUNCTION cboard_archived_guard_project();
CREATE TRIGGER archived_guard BEFORE INSERT OR UPDATE ON whiteboards
 FOR EACH ROW EXECUTE FUNCTION cboard_archived_guard_project();
CREATE TRIGGER archived_guard BEFORE INSERT ON agent_grants
 FOR EACH ROW EXECUTE FUNCTION cboard_archived_guard_project();
CREATE TRIGGER archived_guard BEFORE INSERT ON project_invitations
 FOR EACH ROW EXECUTE FUNCTION cboard_archived_guard_project();
CREATE TRIGGER archived_guard BEFORE INSERT OR UPDATE ON whiteboard_elements
 FOR EACH ROW EXECUTE FUNCTION cboard_archived_guard_board();
CREATE TRIGGER archived_guard BEFORE INSERT ON whiteboard_files
 FOR EACH ROW EXECUTE FUNCTION cboard_archived_guard_board();
CREATE TRIGGER archived_guard BEFORE INSERT ON access_tokens
 FOR EACH ROW EXECUTE FUNCTION cboard_archived_guard_token();
