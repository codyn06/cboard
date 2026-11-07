-- Access token management (#33). Members issue, list and revoke their own personal access
-- tokens from a signed-in session. The runtime role keeps read-only table access (005); every
-- write goes through the SECURITY DEFINER functions below. Errors use SQLSTATE CB400 (bad
-- input), CB403 (not allowed), CB409 (conflict), as in 009.
-- Trust boundary (as in 009): the functions take the acting user as a parameter; the API passes
-- only the principal from a verified session cookie, never one from a bearer token.
-- The secret never reaches the database: the API generates it and passes only its SHA-256 hash.
ALTER TABLE access_tokens ADD COLUMN created_at timestamptz NOT NULL DEFAULT now();
CREATE INDEX access_tokens_grant ON access_tokens(grant_id);

-- Issues one token for the actor in a project: a new client (the label), a new grant (the
-- scopes) and the token. Viewers may only take read scopes. Lifetime 1 to 90 days. At most 25
-- active tokens per member and project.
CREATE FUNCTION cboard_issue_token(p_actor uuid, p_project uuid, p_label text, p_scopes text[],
                                   p_ttl interval, p_client uuid, p_grant uuid, p_token uuid,
                                   p_hash text)
 RETURNS uuid LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_role text := cboard_member_role(p_project, p_actor);
 v_label text := btrim(p_label);
BEGIN
 IF v_role IS NULL THEN
  RAISE EXCEPTION 'not a member' USING ERRCODE = 'CB403';
 END IF;
 IF v_label IS NULL OR length(v_label) NOT BETWEEN 1 AND 100 THEN
  RAISE EXCEPTION 'label must be 1 to 100 characters' USING ERRCODE = 'CB400';
 END IF;
 IF p_scopes IS NULL OR cardinality(p_scopes) = 0
    OR NOT (p_scopes <@ ARRAY['graph:read','graph:contribute','graph:context',
                              'board:read','board:write']::text[])
    OR cardinality(p_scopes) <> (SELECT count(DISTINCT s) FROM unnest(p_scopes) s) THEN
  RAISE EXCEPTION 'invalid scopes' USING ERRCODE = 'CB400';
 END IF;
 IF v_role NOT IN ('owner','admin','editor')
    AND p_scopes && ARRAY['graph:contribute','graph:context','board:write']::text[] THEN
  RAISE EXCEPTION 'viewers can only have read scopes' USING ERRCODE = 'CB403';
 END IF;
 IF p_ttl IS NULL OR p_ttl < interval '1 day' OR p_ttl > interval '90 days' THEN
  RAISE EXCEPTION 'token lifetime must be 1 to 90 days' USING ERRCODE = 'CB400';
 END IF;
 IF p_hash IS NULL OR p_hash !~ '^[0-9a-f]{64}$' THEN
  RAISE EXCEPTION 'invalid token hash' USING ERRCODE = 'CB400';
 END IF;
 PERFORM pg_advisory_xact_lock(hashtextextended('cboard_issue_token:' || p_project::text || ':'
                                                || p_actor::text, 0));
 IF (SELECT count(*) FROM access_tokens t JOIN agent_grants g ON g.id = t.grant_id
      WHERE g.project_id = p_project AND g.user_id = p_actor AND t.revoked_at IS NULL
        AND g.revoked_at IS NULL AND t.expires_at > now()) >= 25 THEN
  RAISE EXCEPTION 'too many active tokens' USING ERRCODE = 'CB409';
 END IF;
 INSERT INTO agent_clients(id, user_id, label) VALUES (p_client, p_actor, v_label);
 INSERT INTO agent_grants(id, client_id, project_id, user_id, scopes)
 VALUES (p_grant, p_client, p_project, p_actor, p_scopes);
 INSERT INTO access_tokens(id, grant_id, token_hash, expires_at)
 VALUES (p_token, p_grant, p_hash, now() + p_ttl);
 RETURN p_token;
END $$;

-- Revokes one of the actor's own active tokens in a project. Takes effect on the next request
-- (tokens are looked up per request). False when there is no such active token.
CREATE FUNCTION cboard_revoke_token(p_actor uuid, p_project uuid, p_token uuid)
 RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
BEGIN
 UPDATE access_tokens t SET revoked_at = now()
  FROM agent_grants g
  WHERE t.id = p_token AND g.id = t.grant_id AND g.project_id = p_project
    AND g.user_id = p_actor AND t.revoked_at IS NULL AND t.expires_at > now();
 RETURN FOUND;
END $$;

REVOKE ALL ON FUNCTION cboard_issue_token(uuid, uuid, text, text[], interval, uuid, uuid, uuid,
 text), cboard_revoke_token(uuid, uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION cboard_issue_token(uuid, uuid, text, text[], interval, uuid, uuid,
 uuid, text), cboard_revoke_token(uuid, uuid, uuid) TO cboard_runtime;
