-- Project creation (#77). Any signed-in user may create projects they own, up to 50. The
-- runtime role keeps read-only table access (004); the write goes through the SECURITY DEFINER
-- function below. Errors use SQLSTATE CB400 (bad input), CB403 (not allowed), CB409 (conflict),
-- as in 009 and 010. Trust boundary (as in 009): the API passes only the principal from a
-- verified session cookie. The default human and AI boards come from the default_boards trigger
-- (007). The legacy workspace_members table is not needed: project access is project_members.

CREATE FUNCTION cboard_create_project(p_actor uuid, p_project uuid, p_title text,
                                      p_visibility text)
 RETURNS uuid LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_title text := btrim(p_title);
BEGIN
 IF p_actor IS NULL OR NOT EXISTS (SELECT 1 FROM users WHERE id = p_actor) THEN
  RAISE EXCEPTION 'unknown user' USING ERRCODE = 'CB403';
 END IF;
 IF v_title IS NULL OR length(v_title) NOT BETWEEN 1 AND 200 THEN
  RAISE EXCEPTION 'title must be 1 to 200 characters' USING ERRCODE = 'CB400';
 END IF;
 IF p_visibility IS NULL OR p_visibility NOT IN ('private','public') THEN
  RAISE EXCEPTION 'visibility must be private or public' USING ERRCODE = 'CB400';
 END IF;
 PERFORM pg_advisory_xact_lock(hashtextextended('cboard_create_project:' || p_actor::text, 0));
 IF (SELECT count(*) FROM projects WHERE owner_id = p_actor) >= 50 THEN
  RAISE EXCEPTION 'too many projects' USING ERRCODE = 'CB409';
 END IF;
 INSERT INTO projects(id, title, visibility, owner_id)
 VALUES (p_project, v_title, p_visibility, p_actor);
 INSERT INTO project_members(project_id, user_id, role) VALUES (p_project, p_actor, 'owner');
 RETURN p_project;
END $$;

REVOKE ALL ON FUNCTION cboard_create_project(uuid, uuid, text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION cboard_create_project(uuid, uuid, text, text) TO cboard_runtime;
