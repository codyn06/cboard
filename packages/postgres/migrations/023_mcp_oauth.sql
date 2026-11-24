-- MCP OAuth 2.1 via the Supabase OAuth server (#34). Everything here is inert until the owner
-- turns it on: the server accepts OAuth access tokens only with CBOARD_MCP_OAUTH=1, and the hook
-- below changes tokens only once the owner registers it in the Supabase dashboard.
--
-- Design: Supabase issues the access token (a JWT with client_id); cboard keeps the rights. A
-- consent page in the web app stores an OAuth grant per (user, client): one project and graph
-- scopes. The grant is an ordinary agent client + agent grant + access token (010), so effective
-- rights stay min(grant scopes, live membership) through the same code as personal tokens. The
-- access token row holds the hash of a random secret nobody ever sees, so it cannot be presented
-- as a personal token; it only gives the grant an expiry and a revocation switch.
-- Errors use SQLSTATE CB400/CB403/CB409 (as in 009 and 010).

-- 1. Audience. A Supabase Custom Access Token Hook cannot read the server environment, so the
-- MCP resource URL is stored here. The owner sets it once (and again if the URL changes):
--   INSERT INTO oauth_resource_config(resource) VALUES ('https://cboard.example.com/mcp')
--   ON CONFLICT (singleton) DO UPDATE SET resource = excluded.resource;
-- Without a row the hook changes nothing, tokens keep aud "authenticated" and /mcp refuses them.
CREATE TABLE oauth_resource_config (
 singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
 resource text NOT NULL CHECK (
  (resource ~ '^https://[^[:space:]?#]+$' OR resource ~ '^http://(127\.0\.0\.1|localhost)(:[0-9]+)?/[^[:space:]?#]*$')
  AND length(resource) <= 500)
);
REVOKE ALL ON oauth_resource_config FROM PUBLIC;

-- Supabase calls this hook as supabase_auth_admin for every token it mints. Only tokens that carry
-- a client_id (issued to an OAuth client, never a person's own session) get the new audience. It
-- runs as its owner so supabase_auth_admin needs no table access.
CREATE FUNCTION cboard_oauth_access_token_hook(event jsonb)
 RETURNS jsonb LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_resource text;
BEGIN
 IF jsonb_typeof(event -> 'claims' -> 'client_id') = 'string' THEN
  SELECT resource INTO v_resource FROM oauth_resource_config;
  IF v_resource IS NOT NULL THEN
   event := jsonb_set(event, '{claims,aud}', to_jsonb(v_resource));
  END IF;
 END IF;
 RETURN event;
END $$;
REVOKE ALL ON FUNCTION cboard_oauth_access_token_hook(jsonb) FROM PUBLIC;
-- Lets the server compare the stored URL with its own configuration at boot (a warning only).
CREATE FUNCTION cboard_oauth_resource()
 RETURNS text LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public AS $$
 SELECT resource FROM oauth_resource_config
$$;
REVOKE ALL ON FUNCTION cboard_oauth_resource() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION cboard_oauth_resource() TO cboard_runtime;
-- The Supabase roles do not exist on a plain PostgreSQL server (local development, tests).
DO $do$
DECLARE
 v_role text;
BEGIN
 FOREACH v_role IN ARRAY ARRAY['anon', 'authenticated', 'service_role'] LOOP
  IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = v_role) THEN
   EXECUTE format('REVOKE ALL ON FUNCTION cboard_oauth_access_token_hook(jsonb) FROM %I', v_role);
   EXECUTE format('REVOKE ALL ON FUNCTION cboard_oauth_resource() FROM %I', v_role);
   -- Supabase default privileges may grant these roles access to new public tables.
   EXECUTE format('REVOKE ALL ON oauth_resource_config FROM %I', v_role);
  END IF;
 END LOOP;
 IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'supabase_auth_admin') THEN
  GRANT USAGE ON SCHEMA public TO supabase_auth_admin;
  GRANT EXECUTE ON FUNCTION cboard_oauth_access_token_hook(jsonb) TO supabase_auth_admin;
 END IF;
END $do$;

-- 2. Grants. One row per consent; project, scopes, expiry and revocation live on the linked agent
-- grant and token, so there is one source of truth. At most one active grant per (user, client):
-- a new consent revokes the previous one. Deleting a project removes its grants (cascade).
CREATE TABLE oauth_grants (
 id uuid PRIMARY KEY,
 user_id uuid NOT NULL REFERENCES users(id),
 -- The Supabase OAuth client id (the client_id claim of its tokens).
 client_id text NOT NULL CHECK (client_id ~ '^[A-Za-z0-9._:-]{1,255}$'),
 client_name text NOT NULL CHECK (length(client_name) BETWEEN 1 AND 200),
 agent_grant_id uuid NOT NULL UNIQUE REFERENCES agent_grants(id) ON DELETE CASCADE,
 created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX oauth_grants_user_client ON oauth_grants(user_id, client_id, created_at DESC);
REVOKE ALL ON oauth_grants FROM PUBLIC;
GRANT SELECT ON oauth_grants TO cboard_runtime;
-- Row level security keeps the Supabase Data API roles out even if a grant appears later. The
-- functions below run as the table owner, who bypasses it; the runtime role only reads grants,
-- so it gets a read policy (without one it would see nothing). oauth_resource_config has no policy.
ALTER TABLE oauth_resource_config ENABLE ROW LEVEL SECURITY;
ALTER TABLE oauth_grants ENABLE ROW LEVEL SECURITY;
CREATE POLICY oauth_grants_runtime_read ON oauth_grants FOR SELECT TO cboard_runtime USING (true);
DO $do$
DECLARE
 v_role text;
BEGIN
 FOREACH v_role IN ARRAY ARRAY['anon', 'authenticated', 'service_role'] LOOP
  IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = v_role) THEN
   EXECUTE format('REVOKE ALL ON oauth_grants FROM %I', v_role);
  END IF;
 END LOOP;
END $do$;

-- Records a consent for the actor: replaces the actor's earlier grant for this client, then issues
-- the new one through cboard_issue_token (010), so membership, the viewer rule (no write scopes),
-- the 1 to 90 day lifetime and the 25 active token cap are the same as for personal tokens. Only
-- graph scopes are allowed. Returns when the grant expires.
CREATE FUNCTION cboard_oauth_grant_create(p_actor uuid, p_client_id text, p_client_name text,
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
 IF p_scopes IS NULL OR NOT (p_scopes <@ ARRAY['graph:read','graph:contribute','graph:context']::text[])
 THEN
  RAISE EXCEPTION 'invalid scopes' USING ERRCODE = 'CB400';
 END IF;
 PERFORM pg_advisory_xact_lock(hashtextextended('cboard_oauth_grant:' || p_actor::text || ':'
                                                || p_client_id, 0));
 UPDATE access_tokens t SET revoked_at = now()
  FROM oauth_grants o
  WHERE o.user_id = p_actor AND o.client_id = p_client_id AND t.grant_id = o.agent_grant_id
    AND t.revoked_at IS NULL;
 UPDATE agent_grants g SET revoked_at = now()
  FROM oauth_grants o
  WHERE o.user_id = p_actor AND o.client_id = p_client_id AND g.id = o.agent_grant_id
    AND g.revoked_at IS NULL;
 PERFORM cboard_issue_token(p_actor, p_project, 'OAuth: ' || left(v_name, 90), p_scopes, p_ttl,
                            p_client, p_grant, p_token,
                            encode(sha256(convert_to(gen_random_uuid()::text
                                                     || gen_random_uuid()::text, 'UTF8')), 'hex'));
 INSERT INTO oauth_grants(id, user_id, client_id, client_name, agent_grant_id)
 VALUES (p_id, p_actor, p_client_id, v_name, p_grant);
 RETURN (SELECT expires_at FROM access_tokens WHERE id = p_token);
END $$;

-- Revokes one of the actor's own grants. Takes effect on the next request (grants are looked up
-- per request). False when there is no such active grant.
CREATE FUNCTION cboard_oauth_grant_revoke(p_actor uuid, p_id uuid)
 RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public AS $$
DECLARE
 v_tokens int;
 v_grants int;
BEGIN
 UPDATE access_tokens t SET revoked_at = now()
  FROM oauth_grants o
  WHERE o.id = p_id AND o.user_id = p_actor AND t.grant_id = o.agent_grant_id
    AND t.revoked_at IS NULL;
 GET DIAGNOSTICS v_tokens = ROW_COUNT;
 UPDATE agent_grants g SET revoked_at = now()
  FROM oauth_grants o
  WHERE o.id = p_id AND o.user_id = p_actor AND g.id = o.agent_grant_id AND g.revoked_at IS NULL;
 GET DIAGNOSTICS v_grants = ROW_COUNT;
 RETURN v_tokens > 0 OR v_grants > 0;
END $$;

REVOKE ALL ON FUNCTION
 cboard_oauth_grant_create(uuid, text, text, uuid, text[], interval, uuid, uuid, uuid, uuid),
 cboard_oauth_grant_revoke(uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION
 cboard_oauth_grant_create(uuid, text, text, uuid, text[], interval, uuid, uuid, uuid, uuid),
 cboard_oauth_grant_revoke(uuid, uuid) TO cboard_runtime;
