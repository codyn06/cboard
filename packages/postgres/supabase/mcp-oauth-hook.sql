-- MCP OAuth (#34): Custom Access Token Hook for the Supabase OAuth server.
-- Run once in the Supabase SQL editor, which uses the project's `postgres` database. Supabase Auth
-- runs hooks only from that database (pg-functions://postgres/<schema>/<function>); cboard's own
-- tables live in the separate `cboard` database, so migration 023's copy of this hook cannot be
-- registered. Replace the URL below with CBOARD_MCP_RESOURCE (the same value as the
-- oauth_resource_config row in the cboard database), then register
-- public.cboard_oauth_access_token_hook under Authentication > Hooks > Custom Access Token.
-- Only tokens issued to an OAuth client (they carry a string client_id) get the new audience; a
-- person's own sign-in session keeps the default one.
CREATE OR REPLACE FUNCTION public.cboard_oauth_access_token_hook(event jsonb)
 RETURNS jsonb LANGUAGE plpgsql STABLE SET search_path = pg_catalog AS $$
BEGIN
 IF jsonb_typeof(event -> 'claims' -> 'client_id') = 'string' THEN
  event := jsonb_set(event, '{claims,aud}', to_jsonb('https://cboard.example.com/mcp'::text));
 END IF;
 RETURN event;
END $$;
REVOKE ALL ON FUNCTION public.cboard_oauth_access_token_hook(jsonb) FROM PUBLIC, anon, authenticated, service_role;
GRANT USAGE ON SCHEMA public TO supabase_auth_admin;
GRANT EXECUTE ON FUNCTION public.cboard_oauth_access_token_hook(jsonb) TO supabase_auth_admin;
