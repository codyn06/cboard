-- One OAuth client may hold one connection per project, so an MCP client can use /mcp/p/<id> for
-- several projects. Replaces cboard_oauth_grant_create from 024 with the same signature, so its
-- EXECUTE grants stay. Only the revoke step changes: a new consent replaces the earlier grant of
-- the same user, client and project, and leaves the client's grants on other projects alone. The
-- advisory lock stays per user and client.

CREATE OR REPLACE FUNCTION cboard_oauth_grant_create(p_actor uuid, p_client_id text, p_client_name text,
                                          p_project uuid, p_scopes text[], p_ttl interval,
                                          p_id uuid, p_client uuid, p_grant uuid, p_token uuid)
 RETURNS timestamptz LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_name text := btrim(p_client_name);
BEGIN
 IF p_actor IS NULL OR NOT EXISTS (SELECT 1 FROM users WHERE id = p_actor) THEN
  RAISE EXCEPTION 'unknown user' USING ERRCODE = 'CB403';
 END IF;
 IF p_client_id IS NULL OR p_client_id !~ '^[A-Za-z0-9._:-]{1,255}$' THEN
  RAISE EXCEPTION 'invalid client id' USING ERRCODE = 'CB400';
 END IF;
 IF v_name IS NULL OR length(v_name) NOT BETWEEN 1 AND 200 THEN
  RAISE EXCEPTION 'client name must be 1 to 200 characters' USING ERRCODE = 'CB400';
 END IF;
 IF p_scopes IS NULL OR NOT (p_scopes <@ ARRAY['graph:read','graph:contribute','graph:context','board:read','board:write']::text[])
 THEN
  RAISE EXCEPTION 'invalid scopes' USING ERRCODE = 'CB400';
 END IF;
 PERFORM pg_advisory_xact_lock(hashtextextended('cboard_oauth_grant:' || p_actor::text || ':'
                                                || p_client_id, 0));
 UPDATE access_tokens t SET revoked_at = now()
  FROM oauth_grants o JOIN agent_grants g ON g.id = o.agent_grant_id
  WHERE o.user_id = p_actor AND o.client_id = p_client_id AND g.project_id = p_project
    AND t.grant_id = o.agent_grant_id AND t.revoked_at IS NULL;
 UPDATE agent_grants g SET revoked_at = now()
  FROM oauth_grants o
  WHERE o.user_id = p_actor AND o.client_id = p_client_id AND g.id = o.agent_grant_id
    AND g.project_id = p_project AND g.revoked_at IS NULL;
 PERFORM cboard_issue_token(p_actor, p_project, 'OAuth: ' || left(v_name, 90), p_scopes, p_ttl,
                            p_client, p_grant, p_token,
                            encode(sha256(convert_to(gen_random_uuid()::text
                                                     || gen_random_uuid()::text, 'UTF8')), 'hex'));
 INSERT INTO oauth_grants(id, user_id, client_id, client_name, agent_grant_id)
 VALUES (p_id, p_actor, p_client_id, v_name, p_grant);
 RETURN (SELECT expires_at FROM access_tokens WHERE id = p_token);
END $$;
