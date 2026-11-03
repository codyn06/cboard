-- Graph identity is independent of legacy workspaces and boards.
CREATE TABLE projects (
 id uuid PRIMARY KEY, title text NOT NULL,
 visibility text NOT NULL CHECK (visibility IN ('private','public')),
 owner_id uuid NOT NULL
);
CREATE TABLE project_members (
 project_id uuid NOT NULL REFERENCES projects(id), user_id uuid NOT NULL,
 role text NOT NULL CHECK (role IN ('owner','admin','editor','viewer')),
 removed_at timestamptz, PRIMARY KEY(project_id,user_id)
);
REVOKE ALL ON projects, project_members FROM PUBLIC;
GRANT SELECT ON projects, project_members TO cboard_runtime;
