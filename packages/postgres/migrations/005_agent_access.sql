CREATE TABLE agent_clients (
 id uuid PRIMARY KEY, user_id uuid NOT NULL, label text NOT NULL,
 UNIQUE(id,user_id)
);
CREATE TABLE agent_grants (
 id uuid PRIMARY KEY, client_id uuid NOT NULL, project_id uuid NOT NULL,
 user_id uuid NOT NULL, scopes text[] NOT NULL,
 revoked_at timestamptz,
 FOREIGN KEY(client_id,user_id) REFERENCES agent_clients(id,user_id),
 FOREIGN KEY(project_id,user_id) REFERENCES project_members(project_id,user_id),
 CHECK (scopes <@ ARRAY['graph:read','graph:contribute','graph:context']::text[])
);
CREATE INDEX agent_grants_project ON agent_grants(project_id);
CREATE TABLE access_tokens (
 id uuid PRIMARY KEY, grant_id uuid NOT NULL REFERENCES agent_grants(id),
 token_hash text NOT NULL UNIQUE CHECK (token_hash ~ '^[0-9a-f]{64}$'),
 expires_at timestamptz NOT NULL, revoked_at timestamptz
);
REVOKE ALL ON agent_clients, agent_grants, access_tokens FROM PUBLIC;
-- Provisioning and revocation use trusted owner credentials, never the HTTP runtime.
GRANT SELECT ON agent_clients, agent_grants, access_tokens TO cboard_runtime;
