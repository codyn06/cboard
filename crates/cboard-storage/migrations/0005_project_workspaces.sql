-- #312 PR 2: the local repository root a project's Workspace Docs and Active Runs are read from.
-- One root per project; the server validates and canonicalizes it before storing (local mode only).
CREATE TABLE project_workspaces (
  project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
  root TEXT NOT NULL,
  bound_at TEXT NOT NULL
);
