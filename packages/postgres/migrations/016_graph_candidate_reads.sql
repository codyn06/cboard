-- Activity walks recent contribution batches, then looks up only their candidate revisions.
CREATE INDEX graph_contributions_recent ON graph_contributions(project_id,created_at DESC,id DESC);
CREATE INDEX graph_nodes_contribution ON graph_nodes(project_id,contribution_id);
CREATE INDEX graph_edges_contribution ON graph_edges(project_id,contribution_id);
