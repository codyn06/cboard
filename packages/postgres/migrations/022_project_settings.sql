-- Project and account settings (owner decision 2026-11-22): rename a project, switch it between
-- private and public, change one's own display name. Same pattern as 009 and 013: the runtime role
-- keeps read-only table access and every write goes through the SECURITY DEFINER functions below;
-- the API passes only the principal of a verified human session (agents have no path to them).
-- Errors use SQLSTATE CB400 (bad input), CB403 (not allowed), CB404 (no such project for the caller;
-- one answer for strangers and unknown ids), CB409 (project archived).

-- Settings changes join the lifecycle audit trail (append-only, outlives the project). project_name
-- is the name after the change; old_value and new_value hold the previous and new title (rename) or
-- the previous and new visibility (visibility). They stay NULL for archive, restore and delete.
ALTER TABLE project_lifecycle_events DROP CONSTRAINT project_lifecycle_events_action_check;
ALTER TABLE project_lifecycle_events ADD CONSTRAINT project_lifecycle_events_action_check
 CHECK (action IN ('archive','restore','delete','rename','visibility'));
ALTER TABLE project_lifecycle_events ADD COLUMN old_value text, ADD COLUMN new_value text;

-- Role gate shared by the two project functions. The role is checked, the project row locked (so a
-- concurrent archive, restore or removal serializes with the change), then the role is checked again.
CREATE FUNCTION cboard_settings_project(p_actor uuid, p_project uuid, p_owner_only boolean)
 RETURNS projects LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_role text;
 v_project projects;
BEGIN
 v_role := CASE WHEN p_actor IS NULL OR p_project IS NULL THEN NULL
                ELSE cboard_member_role(p_project, p_actor) END;
 IF v_role IS NULL THEN
  RAISE EXCEPTION 'not found' USING ERRCODE = 'CB404';
 END IF;
 SELECT * INTO v_project FROM projects WHERE id = p_project FOR UPDATE;
 IF NOT FOUND THEN
  RAISE EXCEPTION 'not found' USING ERRCODE = 'CB404';
 END IF;
 v_role := cboard_member_role(p_project, p_actor);
 IF v_role IS NULL THEN
  RAISE EXCEPTION 'not found' USING ERRCODE = 'CB404';
 END IF;
 IF v_role NOT IN ('owner','admin') OR (p_owner_only AND v_role <> 'owner') THEN
  RAISE EXCEPTION 'not allowed for your role' USING ERRCODE = 'CB403';
 END IF;
 IF v_project.archived_at IS NOT NULL THEN
  RAISE EXCEPTION 'project is archived' USING ERRCODE = 'CB409';
 END IF;
 RETURN v_project;
END $$;
REVOKE ALL ON FUNCTION cboard_settings_project(uuid, uuid, boolean) FROM PUBLIC;

-- Owner or admin. Same title rules as creation (011): trimmed, 1 to 200 characters, not unique.
-- A change to the same title writes nothing. Returns the stored title.
CREATE FUNCTION cboard_rename_project(p_actor uuid, p_project uuid, p_title text)
 RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_title text := btrim(p_title);
 v_project projects := cboard_settings_project(p_actor, p_project, false);
BEGIN
 IF v_title IS NULL OR length(v_title) NOT BETWEEN 1 AND 200 THEN
  RAISE EXCEPTION 'title must be 1 to 200 characters' USING ERRCODE = 'CB400';
 END IF;
 IF v_title <> v_project.title THEN
  UPDATE projects SET title = v_title WHERE id = p_project;
  INSERT INTO project_lifecycle_events(project_id, project_name, action, actor_id, old_value, new_value)
  VALUES (p_project, v_title, 'rename', p_actor, v_project.title, v_title);
 END IF;
 RETURN v_title;
END $$;

-- Owner only. The publish gate (021) is untouched: going public exposes only nodes already marked
-- public. Archived projects are refused, so archived_visibility (013) is never out of step. Setting
-- the current value writes nothing. Returns the stored visibility.
CREATE FUNCTION cboard_set_project_visibility(p_actor uuid, p_project uuid, p_visibility text)
 RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_project projects := cboard_settings_project(p_actor, p_project, true);
BEGIN
 IF p_visibility IS NULL OR p_visibility NOT IN ('private','public') THEN
  RAISE EXCEPTION 'visibility must be private or public' USING ERRCODE = 'CB400';
 END IF;
 IF p_visibility <> v_project.visibility THEN
  UPDATE projects SET visibility = p_visibility WHERE id = p_project;
  INSERT INTO project_lifecycle_events(project_id, project_name, action, actor_id, old_value, new_value)
  VALUES (p_project, v_project.title, 'visibility', p_actor, v_project.visibility, p_visibility);
 END IF;
 RETURN p_visibility;
END $$;

-- A person changes their own display name: trimmed, 1 to 200 characters. Returns the stored name.
CREATE FUNCTION cboard_set_display_name(p_actor uuid, p_name text)
 RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_name text := btrim(p_name);
BEGIN
 IF v_name IS NULL OR length(v_name) NOT BETWEEN 1 AND 200 THEN
  RAISE EXCEPTION 'display name must be 1 to 200 characters' USING ERRCODE = 'CB400';
 END IF;
 UPDATE users SET display_name = v_name WHERE id = p_actor;
 IF NOT FOUND THEN
  RAISE EXCEPTION 'unknown user' USING ERRCODE = 'CB403';
 END IF;
 RETURN v_name;
END $$;

REVOKE ALL ON FUNCTION cboard_rename_project(uuid, uuid, text),
 cboard_set_project_visibility(uuid, uuid, text), cboard_set_display_name(uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION cboard_rename_project(uuid, uuid, text),
 cboard_set_project_visibility(uuid, uuid, text), cboard_set_display_name(uuid, text)
 TO cboard_runtime;
