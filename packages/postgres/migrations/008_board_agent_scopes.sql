-- Explicit opt-in only: existing grants retain exactly their current scopes.
ALTER TABLE agent_grants DROP CONSTRAINT agent_grants_scopes_check;
ALTER TABLE agent_grants ADD CONSTRAINT agent_grants_scopes_check
 CHECK (scopes <@ ARRAY['graph:read','graph:contribute','graph:context','board:read','board:write']::text[]);
