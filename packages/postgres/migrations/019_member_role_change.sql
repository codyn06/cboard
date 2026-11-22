-- Change a member's role in place (#138). Same trust boundary as migration 009: the acting user is
-- a parameter, so the API must only pass the verified session principal.
-- Rules: only the owner or an admin acts; the new role is admin, editor or viewer (ownership is
-- never granted here, so there is always exactly one owner and the owner is never demoted); an
-- admin is promoted or demoted only by the owner and only the owner grants admin (nobody escalates
-- above their own role). Returns false when the user is not an active member. Archived projects
-- are read-only (CB451).
CREATE FUNCTION cboard_set_member_role(p_actor uuid, p_project uuid, p_user uuid, p_role text)
 RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_actor text;
 v_target text;
BEGIN
 -- Lock both rows (in id order) so a concurrent change or removal cannot slip in between the
 -- checks below and the UPDATE.
 PERFORM 1 FROM project_members
  WHERE project_id = p_project AND user_id IN (p_actor, p_user) AND removed_at IS NULL
  ORDER BY user_id FOR UPDATE;
 v_actor := cboard_member_role(p_project, p_actor);
 v_target := cboard_member_role(p_project, p_user);
 IF v_actor IS NULL OR v_actor NOT IN ('owner','admin') THEN
  RAISE EXCEPTION 'only the owner or an admin can change roles' USING ERRCODE = 'CB403';
 END IF;
 IF p_role IS NULL OR p_role NOT IN ('admin','editor','viewer') THEN
  RAISE EXCEPTION 'role must be admin, editor or viewer' USING ERRCODE = 'CB400';
 END IF;
 IF v_target IS NULL THEN
  RETURN false;
 END IF;
 IF v_target = 'owner'
    OR ((v_target = 'admin' OR p_role = 'admin') AND v_actor <> 'owner') THEN
  RAISE EXCEPTION 'not allowed' USING ERRCODE = 'CB403';
 END IF;
 PERFORM cboard_assert_project_writable(p_project);
 UPDATE project_members SET role = p_role
  WHERE project_id = p_project AND user_id = p_user AND removed_at IS NULL AND role = v_target;
 RETURN FOUND;
END $$;

REVOKE ALL ON FUNCTION cboard_set_member_role(uuid, uuid, uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION cboard_set_member_role(uuid, uuid, uuid, text) TO cboard_runtime;
