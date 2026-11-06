-- Accounts and invitations (#29). The runtime reads these tables; every write goes through the
-- SECURITY DEFINER functions below, which enforce invite-only sign-in and owner/admin rules in
-- the database. Errors use SQLSTATE CB400 (bad input), CB403 (not allowed), CB409 (conflict).
-- Trust boundary: the functions take the acting user as a parameter, so the runtime role can act
-- as anyone; the API must only ever pass the principal from a verified session cookie.
CREATE TABLE users (
 id uuid PRIMARY KEY,
 email text NOT NULL UNIQUE CHECK (email = lower(email) AND email ~ '^[^@\s]+@[^@\s]+$'),
 display_name text CHECK (length(display_name) <= 200),
 created_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE auth_identities (
 provider text NOT NULL CHECK (provider IN ('supabase')),
 subject text NOT NULL CHECK (length(subject) BETWEEN 1 AND 255),
 user_id uuid NOT NULL REFERENCES users(id),
 created_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY (provider, subject),
 UNIQUE (provider, user_id)
);
CREATE TABLE project_invitations (
 id uuid PRIMARY KEY,
 project_id uuid NOT NULL REFERENCES projects(id),
 email text NOT NULL CHECK (email = lower(email) AND email ~ '^[^@\s]+@[^@\s]+$'),
 role text NOT NULL CHECK (role IN ('admin','editor','viewer')),
 invited_by uuid NOT NULL,
 created_at timestamptz NOT NULL DEFAULT now(),
 expires_at timestamptz NOT NULL,
 accepted_at timestamptz, accepted_by uuid REFERENCES users(id),
 revoked_at timestamptz,
 CHECK (expires_at > created_at),
 CHECK ((accepted_at IS NULL) = (accepted_by IS NULL)),
 CHECK (accepted_at IS NULL OR revoked_at IS NULL)
);
-- At most one open invitation per project and email (expired ones are replaced by a new invite).
CREATE UNIQUE INDEX project_invitations_open ON project_invitations(project_id, email)
 WHERE accepted_at IS NULL AND revoked_at IS NULL;
CREATE INDEX project_invitations_email ON project_invitations(email)
 WHERE accepted_at IS NULL AND revoked_at IS NULL;

REVOKE ALL ON users, auth_identities, project_invitations FROM PUBLIC;
GRANT SELECT ON users, auth_identities, project_invitations TO cboard_runtime;

-- The caller's active role in a project, or NULL.
CREATE FUNCTION cboard_member_role(p_project uuid, p_user uuid) RETURNS text
 LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public AS $$
 SELECT role FROM project_members
  WHERE project_id = p_project AND user_id = p_user AND removed_at IS NULL
$$;

-- Maps a verified identity to a user. Order: known identity; a pre-provisioned user with this
-- email and no identity from this provider (linked); an open invitation for this email (new user
-- with id p_new_id). Then accepts every open invitation for the user's stored email (never for a
-- different address the identity reports later). Returns NULL and writes nothing when none
-- apply: invite-only sign-in. Concurrent first sign-ins for one identity or email are
-- serialized by a transaction-scoped advisory lock on the email.
CREATE FUNCTION cboard_sign_in(p_provider text, p_subject text, p_email text, p_new_id uuid)
 RETURNS uuid LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_email text := lower(btrim(p_email));
 v_user uuid;
 v_linked boolean;
BEGIN
 PERFORM pg_advisory_xact_lock(hashtextextended('cboard_sign_in:' || v_email, 0));
 SELECT user_id INTO v_user FROM auth_identities
  WHERE provider = p_provider AND subject = p_subject;
 IF v_user IS NOT NULL THEN
  SELECT email INTO v_email FROM users WHERE id = v_user;
 ELSE
  SELECT u.id, EXISTS (SELECT 1 FROM auth_identities i
                        WHERE i.user_id = u.id AND i.provider = p_provider)
    INTO v_user, v_linked FROM users u WHERE u.email = v_email;
  IF v_linked THEN
   -- The email belongs to another identity of this provider: refuse rather than merge.
   RETURN NULL;
  END IF;
  IF v_user IS NULL THEN
   IF NOT EXISTS (SELECT 1 FROM project_invitations
                   WHERE email = v_email AND accepted_at IS NULL AND revoked_at IS NULL
                     AND expires_at > now()) THEN
    RETURN NULL;
   END IF;
   INSERT INTO users(id, email) VALUES (p_new_id, v_email) RETURNING id INTO v_user;
  END IF;
  INSERT INTO auth_identities(provider, subject, user_id) VALUES (p_provider, p_subject, v_user);
 END IF;
 INSERT INTO project_members(project_id, user_id, role, removed_at)
 SELECT project_id, v_user, role, NULL FROM project_invitations
  WHERE email = v_email AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at > now()
 ON CONFLICT (project_id, user_id) DO UPDATE SET role = EXCLUDED.role, removed_at = NULL
  WHERE project_members.role <> 'owner';
 UPDATE project_invitations SET accepted_at = now(), accepted_by = v_user
  WHERE email = v_email AND accepted_at IS NULL AND revoked_at IS NULL AND expires_at > now();
 RETURN v_user;
END $$;

-- Owner/admin invites an email with a role; an admin invitation needs the owner. Replaces any
-- open invitation for the same project and email.
CREATE FUNCTION cboard_invite(p_actor uuid, p_project uuid, p_email text, p_role text,
                              p_ttl interval, p_id uuid)
 RETURNS uuid LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_email text := lower(btrim(p_email));
 v_actor text := cboard_member_role(p_project, p_actor);
BEGIN
 IF v_actor IS NULL OR v_actor NOT IN ('owner','admin') THEN
  RAISE EXCEPTION 'only the owner or an admin can invite' USING ERRCODE = 'CB403';
 END IF;
 IF p_role IS NULL OR p_role NOT IN ('admin','editor','viewer') THEN
  RAISE EXCEPTION 'role must be admin, editor or viewer' USING ERRCODE = 'CB400';
 END IF;
 IF p_role = 'admin' AND v_actor <> 'owner' THEN
  RAISE EXCEPTION 'only the owner can invite an admin' USING ERRCODE = 'CB403';
 END IF;
 IF p_ttl IS NULL OR p_ttl < interval '1 hour' OR p_ttl > interval '30 days' THEN
  RAISE EXCEPTION 'invitation lifetime must be 1 hour to 30 days' USING ERRCODE = 'CB400';
 END IF;
 IF v_email IS NULL OR v_email !~ '^[^@\s]+@[^@\s]+$' THEN
  RAISE EXCEPTION 'invalid email' USING ERRCODE = 'CB400';
 END IF;
 IF EXISTS (SELECT 1 FROM project_members m JOIN users u ON u.id = m.user_id
             WHERE m.project_id = p_project AND u.email = v_email AND m.removed_at IS NULL) THEN
  RAISE EXCEPTION 'already a member' USING ERRCODE = 'CB409';
 END IF;
 UPDATE project_invitations SET revoked_at = now()
  WHERE project_id = p_project AND email = v_email AND accepted_at IS NULL AND revoked_at IS NULL;
 INSERT INTO project_invitations(id, project_id, email, role, invited_by, expires_at)
 VALUES (p_id, p_project, v_email, p_role, p_actor, now() + p_ttl);
 RETURN p_id;
END $$;

-- Revokes an open invitation; an admin invitation can be revoked only by the owner.
CREATE FUNCTION cboard_revoke_invitation(p_actor uuid, p_invitation uuid)
 RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_inv project_invitations%ROWTYPE;
 v_actor text;
BEGIN
 SELECT * INTO v_inv FROM project_invitations WHERE id = p_invitation;
 v_actor := cboard_member_role(v_inv.project_id, p_actor);
 IF v_inv.id IS NULL OR v_actor IS NULL OR v_actor NOT IN ('owner','admin')
    OR (v_inv.role = 'admin' AND v_actor <> 'owner') THEN
  RAISE EXCEPTION 'not allowed' USING ERRCODE = 'CB403';
 END IF;
 UPDATE project_invitations SET revoked_at = now()
  WHERE id = p_invitation AND accepted_at IS NULL AND revoked_at IS NULL;
 RETURN FOUND;
END $$;

-- Removes a member. The owner cannot be removed; only the owner removes admins. Takes effect on
-- the member's next request (membership is read per request).
CREATE FUNCTION cboard_remove_member(p_actor uuid, p_project uuid, p_user uuid)
 RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_actor text := cboard_member_role(p_project, p_actor);
 v_target text := cboard_member_role(p_project, p_user);
BEGIN
 IF v_actor IS NULL OR v_actor NOT IN ('owner','admin') OR v_target = 'owner'
    OR (v_target = 'admin' AND v_actor <> 'owner') THEN
  RAISE EXCEPTION 'not allowed' USING ERRCODE = 'CB403';
 END IF;
 UPDATE project_members SET removed_at = now()
  WHERE project_id = p_project AND user_id = p_user AND removed_at IS NULL;
 RETURN FOUND;
END $$;

REVOKE ALL ON FUNCTION cboard_member_role(uuid, uuid), cboard_sign_in(text, text, text, uuid),
 cboard_invite(uuid, uuid, text, text, interval, uuid), cboard_revoke_invitation(uuid, uuid),
 cboard_remove_member(uuid, uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION cboard_member_role(uuid, uuid), cboard_sign_in(text, text, text, uuid),
 cboard_invite(uuid, uuid, text, text, interval, uuid), cboard_revoke_invitation(uuid, uuid),
 cboard_remove_member(uuid, uuid, uuid) TO cboard_runtime;
